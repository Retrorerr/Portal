#!/usr/bin/python3 -I
"""`systemctl` for desktops running without systemd.

Android gives an app neither a PID 1 nor a delegated cgroup, so systemd cannot
start inside Portal. Desktops and users still manage session services as user
units and daemons as system units. This runner reads the same unit files from
the standard unit paths and runs their services, so those units work
unchanged: `--user` ones as the desktop user, the others through sudo.

Supported: start, stop, restart, try-restart, reload, reload-or-restart, kill,
enable, disable (with --now), mask, unmask, is-active, is-enabled, is-failed,
status, show, cat, reset-failed, daemon-reload, cancel, list-units,
list-unit-files, list-timers and, for user units, the environment verbs.
Targets start the services and timers they want; sockets and paths are
reported inactive. Starting xdg-desktop-autostart.target runs the session's
XDG autostart entries, as systemd's xdg-autostart-generator units would.
`systemd-run` creates its transient timers through `--portal-run-timer`.

Services get no isolation or resource limits: Android already confines them,
and offers an app no way to add more.
"""
import errno
import fnmatch
import gc
import glob
import json
import os
import random
import re
import select
import shlex
import shutil
import signal
import subprocess
import sys
import time
import traceback
from datetime import datetime, timedelta, timezone
from pathlib import Path

REAL = "/usr/bin/systemctl"
HOME = Path(os.environ.get("HOME") or os.path.expanduser("~"))
RUNTIME = Path(os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}")
STATE = RUNTIME / "portal-systemd"
CONFIG = Path(os.environ.get("XDG_CONFIG_HOME") or HOME / ".config") / "systemd/user"
DATA = Path(os.environ.get("XDG_DATA_HOME") or HOME / ".local/share") / "systemd/user"
# Units made at run time, by systemd-run or for the session. Gone with STATE.
TRANSIENT = STATE / "transient"
# systemd.unit(5)'s user unit load path, highest priority first.
SEARCH = [TRANSIENT, CONFIG, Path("/etc/systemd/user"), RUNTIME / "systemd/user", DATA,
          Path("/usr/local/share/systemd/user"), Path("/usr/share/systemd/user"),
          Path("/usr/local/lib/systemd/user"), Path("/usr/lib/systemd/user")]
ENV_FILE = STATE / "environment"
# Portal runs the sound server outside the guest and shares its sockets, and
# starts the session bus with the desktop. A second sound server started here
# would take over the graph and end all sound, and a second bus would split
# the session, so these are always running and starting, stopping or
# restarting them does nothing.
PROVIDED = {f"{unit}.{kind}" for kind in ("service", "socket") for unit in (
    "pipewire", "pipewire-pulse", "wireplumber", "pipewire-session-manager", "pipewire-media-session",
    "pulseaudio", "dbus", "dbus-broker")}
# Plasma starts these itself, without units. A second one breaks the session.
PLASMA = {"plasma-kwin_wayland.service", "plasma-kwin_x11.service", "plasma-ksmserver.service",
          "plasma-core.target", "plasma-workspace.target", "plasma-workspace-wayland.target",
          "xdg-desktop-autostart.target"}
# Stopping one of these is how a systemd session logs out.
PLASMA_SESSION = {"graphical-session.target", "plasma-workspace.target", "plasma-workspace-wayland.target"}
# Whether units are the system's (/etc/systemd/system) instead of the user's.
SYSTEM = False
# System units enabled through this command, which start with the desktop. A
# package's own choices are left alone: most expect a machine to themselves.
ENABLED = Path("/var/lib/localdesktop/enabled-services")
SYSTEM_PROVIDED = {f"{unit}.{kind}" for kind in ("service", "socket") for unit in (
    "dbus", "dbus-broker", "systemd-logind", "upower", "rtkit-daemon", "systemd-timedated")}
# What Android or Portal does in place of a system service. Starting the Linux
# one could not work, and some would first rewrite the guest's configuration.
ELSEWHERE = (
    ("Android manages the network connection", (
        "NetworkManager*", "networking.*", "systemd-networkd*", "systemd-resolved*", "wpa_supplicant*", "iwd.*",
        "dhcpcd*", "connman*", "ModemManager.*")),
    ("Android manages Bluetooth", ("bluetooth.*",)),
    ("Android manages the firewall", ("ufw.*", "firewalld.*", "nftables.*", "iptables.*", "ip6tables.*")),
    ("Android manages power", ("tlp*", "power-profiles-daemon.*", "tuned*", "thermald.*", "auto-cpufreq.*")),
    ("Android sets the clock", ("systemd-timesyncd.*", "chrony*", "ntp*", "openntpd.*")),
    ("Portal starts the desktop", ("display-manager.*", "sddm*", "gdm*", "lightdm*", "greetd.*", "plasmalogin.*",
                                   "getty@*", "serial-getty@*", "console-getty.*")),
    ("it is part of systemd, which cannot run under Android", ("systemd-*",)),
)
UNIT_TYPES = ("service", "socket", "target", "timer", "path", "slice", "scope",
              "mount", "automount", "swap", "device")
# foo@bar.service: prefix with "@", instance (which may hold dots), suffix.
INSTANCE = re.compile(r"^([^@]+@)(.+)(\.[a-z]+)$")
EXIT_EXEC = 203
# The process name of a unit's supervisor.
SUPERVISOR = "portal-unit"
# Deaths by these signals count as a clean exit, see systemd.service(5).
CLEAN_SIGNALS = [getattr(signal, name) for name in ("SIGHUP", "SIGINT", "SIGTERM", "SIGPIPE")
                 if hasattr(signal, name)]


def use_system_scope():
    """Work on the system's units instead of the user's."""
    global SYSTEM, HOME, RUNTIME, STATE, CONFIG, TRANSIENT, SEARCH, ENV_FILE, PROVIDED
    SYSTEM = True
    HOME, RUNTIME = Path("/root"), Path("/run")
    STATE = RUNTIME / "portal-systemd"
    TRANSIENT = STATE / "transient"
    CONFIG = Path("/etc/systemd/system")
    SEARCH = [TRANSIENT, CONFIG, RUNTIME / "systemd/system", Path("/usr/local/lib/systemd/system"),
              Path("/usr/lib/systemd/system"), Path("/lib/systemd/system")]
    ENV_FILE = STATE / "environment"
    PROVIDED = SYSTEM_PROVIDED


def in_plasma():
    return not SYSTEM and "KDE" in os.environ.get("XDG_CURRENT_DESKTOP", "").split(":")


def provided(name):
    """Whether the session or Portal runs this unit's program itself."""
    return name in PROVIDED or (name in PLASMA and in_plasma())


def done_elsewhere(name):
    """Why a system unit has no place in Portal, or None when it may run."""
    if not SYSTEM or name in PROVIDED:
        return None
    return next((reason for reason, patterns in ELSEWHERE
                 if any(fnmatch.fnmatchcase(name, pattern) for pattern in patterns)), None)


def unit_name(name):
    # Unit names may hold dots, as in org.example.App.
    return name if "." in name and name.rpartition(".")[2] in UNIT_TYPES else name + ".service"


def truthy(value):
    return value.strip().lower() in ("yes", "true", "on", "1", "y", "t")


def is_mask_link(path):
    try:
        return path.is_symlink() and os.path.realpath(path) == "/dev/null"
    except OSError:
        return False


def find_unit(name):
    m = INSTANCE.match(name)
    template = m.group(1) + m.group(3) if m else None
    for candidate in (name, template):
        if not candidate:
            continue
        for directory in SEARCH:
            path = directory / candidate
            if is_mask_link(path) or path.is_file():
                return path
    return None


def main_name(name):
    """The unit an alias such as sshd.service links to."""
    path = find_unit(name)
    try:
        if path is None or not path.is_symlink() or path.name != name:
            return name
        target = os.path.basename(os.path.realpath(path))
    except OSError:
        return name
    return target if target.rpartition(".")[2] in UNIT_TYPES and "@." not in target else name


def is_masked(name):
    path = find_unit(name)
    return path is not None and is_mask_link(path)


def parse_unit(name):
    """Sections of a unit with its drop-ins; values are lists (repeatable)."""
    path = find_unit(name)
    if path is None or is_mask_link(path):
        return None
    m = INSTANCE.match(name)
    names = ([m.group(1) + m.group(3)] if m else []) + [name]
    # One drop-in per file name, the highest priority directory's, applied in
    # name order wherever each came from.
    dropins = {}
    for n in names:
        for directory in reversed(SEARCH):
            d = directory / (n + ".d")
            if d.is_dir():
                dropins.update((file.name, file) for file in d.glob("*.conf"))
    files = [path] + [dropins[key] for key in sorted(dropins) if not is_mask_link(dropins[key])]
    sections = {}
    for file in files:
        section = None
        try:
            lines = file.read_text(errors="replace").splitlines()
        except OSError:
            continue
        joined = []
        for line in lines:
            comment = line.strip()[:1] in ("#", ";")
            if joined and joined[-1].endswith("\\"):
                # A comment inside a continued line is skipped, not joined.
                if not comment:
                    joined[-1] = joined[-1][:-1] + " " + line.strip()
            elif comment:
                continue
            else:
                joined.append(line)
        for line in joined:
            line = line.strip()
            if not line or line[0] in "#;":
                continue
            if line.startswith("[") and line.endswith("]"):
                section = sections.setdefault(line[1:-1], {})
                continue
            if section is None or "=" not in line:
                continue
            key, value = (part.strip() for part in line.split("=", 1))
            if value == "":
                section[key] = []
            else:
                section.setdefault(key, []).append(value)
    sections["__path__"] = [str(path)]
    sections["__files__"] = [str(file) for file in files]
    return sections


def specifiers(value, name):
    if "%" not in value:
        return value
    m = INSTANCE.match(name)
    instance = m.group(2) if m else ""
    stem = name.rpartition(".")[0] or name

    def xdg(variable, fallback):
        if SYSTEM:
            return {"XDG_STATE_HOME": "/var/lib", "XDG_CACHE_HOME": "/var/cache", "XDG_CONFIG_HOME": "/etc"}[variable]
        return os.environ.get(variable) or str(HOME / fallback)

    table = {
        "h": str(HOME), "t": str(RUNTIME), "u": os.environ.get("USER", ""),
        "U": str(os.getuid()), "n": name, "N": stem,
        "p": stem.split("@")[0], "i": instance,
        "I": re.sub(r"\\x([0-9a-fA-F]{2})", lambda m: chr(int(m.group(1), 16)), instance.replace("-", "/")),
        "S": xdg("XDG_STATE_HOME", ".local/state"), "C": xdg("XDG_CACHE_HOME", ".cache"),
        "E": xdg("XDG_CONFIG_HOME", ".config"),
        "L": "/var/log" if SYSTEM else str(HOME / ".local/state/log"), "T": "/tmp", "V": "/var/tmp",
        "H": os.uname().nodename, "%": "%",
    }
    return re.sub(r"%(.)", lambda m: table.get(m.group(1), m.group(0)), value)


def load_env():
    env = {}
    try:
        for line in ENV_FILE.read_text().splitlines():
            if "=" in line:
                k, v = line.split("=", 1)
                env[k] = v
    except OSError:
        pass
    return env


def save_env(env):
    STATE.mkdir(parents=True, exist_ok=True)
    tmp = ENV_FILE.with_suffix(".tmp")
    # The file holds one variable a line, so one that spans lines (an exported
    # shell function) would come back as several others.
    tmp.write_text("".join(f"{k}={v}\n" for k, v in sorted(env.items()) if "\n" not in v))
    tmp.replace(ENV_FILE)


def manager_env():
    if SYSTEM:
        # A daemon starts from a clean environment, not from its caller's.
        kept = {k: os.environ[k] for k in ("LANG", "LC_ALL") if k in os.environ}
        return {"PATH": "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin", **kept}
    env = dict(os.environ)
    env.update(load_env())
    return env


def state_path(name, kind):
    return STATE / f"{name}.{kind}"


def process_fields(pid):
    """What follows the name in /proc/PID/stat: state, parent, group..."""
    return Path("/proc", str(pid), "stat").read_text(errors="replace").rpartition(")")[2].split()


def alive(pid):
    try:
        os.kill(pid, 0)
    except PermissionError:
        pass
    except OSError:
        return False
    try:
        return process_fields(pid)[0] not in "ZX"
    except (OSError, IndexError):
        return True


def read_pid(name):
    try:
        pid = int(state_path(name, "pid").read_text())
    except (OSError, ValueError):
        return None
    return pid if alive(pid) else None


def bus_pid(name):
    """The process that owns a service's BusName=. The session bus starts most
    of these itself, where systemd would have it start the unit."""
    if not name.endswith(".service") or provided(name):
        return None
    names = (parse_unit(name) or {}).get("Service", {}).get("BusName")
    if not names:
        return None
    try:
        reply = subprocess.run(
            ["dbus-send", "--system" if SYSTEM else "--session", "--print-reply=literal", "--reply-timeout=2000",
             "--dest=org.freedesktop.DBus", "/org/freedesktop/DBus",
             "org.freedesktop.DBus.GetConnectionUnixProcessID", f"string:{specifiers(names[-1], name)}"],
            env=manager_env(), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            text=True, timeout=5).stdout.split()
        return int(reply[-1]) if reply else None
    except (OSError, ValueError, subprocess.SubprocessError):
        return None


def main_pid(name):
    """The service's own process, which callers signal, not its supervisor."""
    if not read_pid(name):
        return bus_pid(name)
    try:
        return int(state_path(name, "main").read_text())
    except (OSError, ValueError):
        return bus_pid(name)


def status_of(name):
    if provided(name):
        return "active"
    if read_pid(name) or bus_pid(name):
        return "active"
    try:
        state = state_path(name, "state").read_text().strip() or "inactive"
    except OSError:
        return "inactive"
    if state in ("active", "activating") and state_path(name, "pid").exists():
        return "failed"
    return state


def substate_of(name, active):
    if active == "active":
        if name.endswith(".target"):
            return "active"
        if name.endswith(".timer"):
            return "waiting" if read_pid(name) else "elapsed"
        return "running" if provided(name) or read_pid(name) or bus_pid(name) else "exited"
    if active == "failed":
        return "failed"
    return "dead"


def parse_timespan(raw, default=0.1):
    units = {
        "usec": 1e-6, "us": 1e-6, "\u00b5s": 1e-6,
        "msec": 1e-3, "ms": 1e-3,
        "seconds": 1.0, "second": 1.0, "sec": 1.0, "s": 1.0, "": 1.0,
        "minutes": 60.0, "minute": 60.0, "min": 60.0, "m": 60.0,
        "hours": 3600.0, "hour": 3600.0, "hr": 3600.0, "h": 3600.0,
        "days": 86400.0, "day": 86400.0, "d": 86400.0,
        "weeks": 604800.0, "week": 604800.0, "w": 604800.0,
        "months": 2629800.0, "month": 2629800.0,
        "years": 31557600.0, "year": 31557600.0, "y": 31557600.0,
    }
    text = raw.strip()
    if not text:
        return default
    total = 0.0
    pos = 0
    matched = False
    for match in re.finditer(r"\s*([0-9]+(?:\.[0-9]+)?)\s*([a-zA-Z\u00b5]*)", text):
        if match.start() != pos:
            return default
        pos = match.end()
        # "M" is months and "m" minutes.
        factor = units["month"] if match.group(2) == "M" else units.get(match.group(2).lower())
        if factor is None:
            return default
        total += float(match.group(1)) * factor
        matched = True
    return total if matched and pos == len(text) else default


def system_memory_bytes():
    try:
        for line in Path("/proc/meminfo").read_text().splitlines():
            if line.startswith("MemTotal:"):
                return int(line.split()[1]) * 1024
    except (OSError, ValueError, IndexError):
        pass
    return None


def memory_condition_holds(expr, total=None):
    m = re.match(r"^\s*(<=|>=|<|>|=)\s*([0-9]+)\s*([KMGT]?)\s*$", expr, re.IGNORECASE)
    if not m:
        return True
    if total is None:
        total = system_memory_bytes()
    if total is None:
        return True
    op, amount, suffix = m.group(1), int(m.group(2)), m.group(3).upper()
    scale = {"": 1, "K": 1024, "M": 1024 ** 2, "G": 1024 ** 3, "T": 1024 ** 4}[suffix]
    target = amount * scale
    return {
        "<": total < target, "<=": total <= target, "=": total == target,
        ">=": total >= target, ">": total > target,
    }[op]


def set_status(name, value):
    STATE.mkdir(parents=True, exist_ok=True)
    state_path(name, "state").write_text(value + "\n")


def condition_result(key, value, env):
    """Whether one condition holds, or None for a kind Portal can't judge."""
    if key == "ConditionEnvironment":
        k, has_value, v = value.partition("=")
        return k in env and (not has_value or env[k] == v)
    if key == "ConditionPathExists":
        return os.path.exists(value)
    if key == "ConditionPathExistsGlob":
        return bool(glob.glob(value))
    if key == "ConditionPathIsDirectory":
        return os.path.isdir(value)
    if key == "ConditionPathIsSymbolicLink":
        return os.path.islink(value)
    if key == "ConditionDirectoryNotEmpty":
        return os.path.isdir(value) and bool(os.listdir(value))
    if key == "ConditionFileIsExecutable":
        return os.path.isfile(value) and os.access(value, os.X_OK)
    if key == "ConditionFileNotEmpty":
        return os.path.isfile(value) and os.path.getsize(value) > 0
    if key == "ConditionMemory":
        return memory_condition_holds(value)
    return None


def conditions_hold(unit, name, env):
    # Of the conditions marked with "|" one must hold; of the others, all.
    triggers = []
    for key, values in unit.get("Unit", {}).items():
        for raw in values:
            value = specifiers(raw, name)
            trigger = value.startswith("|")
            value = value[1:].lstrip() if trigger else value
            negate = value.startswith("!")
            value = value[1:].lstrip() if negate else value
            try:
                result = condition_result(key, value, env)
            except OSError:
                result = False
            if result is None:
                continue
            if trigger:
                triggers.append(result != negate)
            elif result == negate:
                return False
    return not triggers or any(triggers)


def expand_word(word, env):
    """systemd's own expansion of one Exec argument, which no shell sees."""
    whole = re.match(r"^\$([A-Za-z_][A-Za-z0-9_]*)$", word)
    if whole:
        return env.get(whole.group(1), "").split()
    return [re.sub(r"\$\$|\$\{([A-Za-z_][A-Za-z0-9_]*)\}",
                   lambda m: env.get(m.group(1), "") if m.group(1) else "$", word)]


def transient(unit):
    """What systemd-run was given. Kept as JSON, which holds any argument."""
    try:
        return json.loads(unit["Service"]["X-Portal-Transient"][-1])
    except (KeyError, IndexError, ValueError):
        return {}


def command_lines(unit, key, name, env=None):
    """The commands of an Exec setting: (argv, failure is ignored)."""
    env = os.environ if env is None else env
    out = []
    given = transient(unit).get("exec") if key == "ExecStart" else None
    if given:
        expand = transient(unit).get("expand", True)
        words = [given[:1], *(expand_word(word, env) if expand else [word] for word in given[1:])]
        return [([word for part in words for word in part], False)]
    for raw in unit.get("Service", {}).get(key, []):
        raw = specifiers(raw, name)
        ignore = renamed = raised = False
        expand = True
        while raw and raw[0] in "-@:+!":
            ignore = ignore or raw[0] == "-"
            renamed = renamed or raw[0] == "@"
            expand = expand and raw[0] != ":"
            raised = raised or raw[0] in "+!"
            raw = raw[1:]
        # A lone ";" separates the commands of one line.
        commands = [[]]
        try:
            for word in shlex.split(raw):
                if word == ";":
                    commands.append([])
                elif expand and commands[-1]:
                    commands[-1] += expand_word(word, env)
                else:
                    commands[-1].append(word)
        except ValueError:
            continue
        for argv in commands:
            if renamed and len(argv) > 1:
                # "@/path argv0 args...": what runs is the path.
                argv = [argv[0], *argv[2:]]
            if argv:
                out.append((Privileged(argv) if raised else argv, ignore))
    return out


class Privileged(list):
    """A command marked "+" or "!": it runs as root whatever User= says."""


def unquote(value):
    value = value.strip()
    if len(value) > 1 and value[0] == value[-1] and value[0] in "\"'":
        return value[1:-1]
    return value


def service_env(unit, name, env):
    """The service's environment, or None when a file it needs is missing."""
    env = dict(env)
    service = unit.get("Service", {})
    for item in service.get("Environment", []):
        try:
            pairs = shlex.split(specifiers(item, name))
        except ValueError:
            continue
        for pair in pairs:
            if "=" in pair:
                k, v = pair.split("=", 1)
                env[k] = v
    env.update(transient(unit).get("env") or {})
    # Files override Environment=, whichever comes first in the unit.
    for item in service.get("EnvironmentFile", []):
        file = specifiers(item, name)
        optional = file.startswith("-")
        file = file[1:] if optional else file
        matches = sorted(glob.glob(file)) if glob.has_magic(file) else [file]
        if not matches and not optional:
            return None
        for path in matches:
            try:
                lines = Path(path).read_text(errors="replace").splitlines()
            except OSError:
                if optional:
                    continue
                return None
            for line in lines:
                line = line.strip()
                if line and line[0] not in "#;" and "=" in line:
                    k, v = line.split("=", 1)
                    env[k.strip()] = unquote(v)
    for item in service.get("UnsetEnvironment", []):
        for k in item.split():
            env.pop(k, None)
    # This process is the manager that directly spawns the unit's commands.
    # Services can verify their parent against MANAGERPID.
    env["MANAGERPID"] = str(os.getpid())
    return env


def service_identity(service):
    """User= and Group= as options for subprocess, which only root can use."""
    user, group = last(service, "User", ""), last(service, "Group", "")
    if not SYSTEM or os.geteuid() != 0 or not (user or group):
        return {}
    import grp
    import pwd
    options = {}
    try:
        if user:
            entry = pwd.getpwuid(int(user)) if user.isdigit() else pwd.getpwnam(user)
            options = {"user": entry.pw_uid, "group": entry.pw_gid,
                       "extra_groups": os.getgrouplist(entry.pw_name, entry.pw_gid)}
        if group:
            options["group"] = int(group) if group.isdigit() else grp.getgrnam(group).gr_gid
        for extra in " ".join(service.get("SupplementaryGroups", [])).split():
            options.setdefault("extra_groups", []).append(grp.getgrnam(extra).gr_gid)
    except KeyError as error:
        # systemd refuses to start it too, unless it makes the user up itself.
        if not truthy(last(service, "DynamicUser", "no")):
            raise OSError(0, str(error).strip("'\"")) from None
        return {}
    return options


def prepare(service, name, env):
    """Folders and login variables a service expects to find. Returns the
    options that run its commands as its user."""
    identity = service_identity(service)
    if "user" in identity:
        import pwd
        entry = pwd.getpwuid(identity["user"])
        for key, value in (("USER", entry.pw_name), ("LOGNAME", entry.pw_name), ("HOME", entry.pw_dir),
                           ("SHELL", entry.pw_shell)):
            env.setdefault(key, value)
    for key, code in (("RuntimeDirectory", "t"), ("StateDirectory", "S"), ("CacheDirectory", "C"),
                      ("LogsDirectory", "L"), ("ConfigurationDirectory", "E")):
        base = Path(specifiers("%" + code, name))
        paths = [base / specifiers(word, name).split(":")[0] for word in " ".join(service.get(key, [])).split()]
        for path in paths:
            new = not path.is_dir()
            path.mkdir(parents=True, exist_ok=True)
            if new:
                path.chmod(int(last(service, key + "Mode", "0755"), 8))
            if identity and key != "ConfigurationDirectory":
                os.chown(path, identity.get("user", -1), identity.get("group", -1))
        if paths:
            env[re.sub(r"(?<=.)([A-Z])", r"_\1", key).upper()] = ":".join(map(str, paths))
    return identity


def run_all(lines, env, cwd, identity=None, **streams):
    """Run commands in turn. One that can't start fails like any other."""
    for argv, ignore in lines:
        try:
            who = {} if isinstance(argv, Privileged) else identity or {}
            code = subprocess.call(argv, env=env, cwd=cwd, **who, **streams)
        except OSError as error:
            print(f"{argv[0]}: {error.strerror}", file=sys.stderr)
            code = EXIT_EXEC
        if code and not ignore:
            return code
    return 0


def last(service, key, default):
    return (service.get(key) or [default])[-1]


def working_directory(service, name):
    if SYSTEM and not service.get("WorkingDirectory"):
        return "/"
    cwd = specifiers(last(service, "WorkingDirectory", "~"), name).lstrip("-")
    return cwd if cwd != "~" and os.path.isdir(cwd) else str(HOME)


def pipe_signal(service):
    """IgnoreSIGPIPE=, on by default: a closed pipe is then an error to the
    program instead of its end. Python ignores the signal itself, and its
    children keep that unless told to restore it."""
    return {"restore_signals": not truthy(last(service, "IgnoreSIGPIPE", "yes"))}


def exec_options(service):
    streams = {"stdin": "StandardInput", "stdout": "StandardOutput", "stderr": "StandardError"}
    nulls = {stream: subprocess.DEVNULL for stream, key in streams.items() if last(service, key, "") == "null"}
    return nulls | pipe_signal(service)


def signal_number(value, default=signal.SIGTERM):
    text = value.strip().upper()
    if text.isdigit():
        return int(text) if int(text) in signal.valid_signals() else default
    return getattr(signal, text if text.startswith("SIG") else "SIG" + text, default)


def stop_timeout(service):
    """Seconds each step of a stop may take. Portal's default is short, since
    a desktop that is closing waits for it."""
    raw = last(service, "TimeoutStopSec", "") or last(service, "TimeoutSec", "")
    if raw.strip().lower() == "infinity":
        return 90.0
    return min(parse_timespan(raw, default=5.0), 90.0) or 90.0


def clean_exit(service, code):
    if code == 0 or -code in CLEAN_SIGNALS:
        return True
    for word in " ".join(service.get("SuccessExitStatus", [])).split():
        if word.isdigit():
            if int(word) == code:
                return True
        elif code < 0 and signal_number(word, None) == -code:
            return True
    return False


def should_restart(service, code):
    if str(code) in " ".join(service.get("RestartPreventExitStatus", [])).split():
        return False
    clean = clean_exit(service, code)
    return {
        "always": True, "on-success": clean, "on-failure": not clean,
        "on-abnormal": not clean and code < 0, "on-abort": not clean and code < 0,
    }.get(last(service, "Restart", "no"), False)


def group_members(group):
    """The live processes of a process group, this one aside."""
    members = []
    for entry in os.listdir("/proc"):
        if not entry.isdigit() or int(entry) == os.getpid():
            continue
        try:
            fields = process_fields(entry)
        except OSError:
            continue
        if len(fields) > 2 and fields[0] not in "ZX" and int(fields[2]) == group:
            members.append(int(entry))
    return members


def children(parent):
    """The live processes `parent` started or, as a subreaper, inherited."""
    found = []
    for entry in os.listdir("/proc"):
        if entry.isdigit():
            try:
                fields = process_fields(entry)
            except OSError:
                continue
            if len(fields) > 1 and fields[0] not in "ZX" and int(fields[1]) == parent:
                found.append(int(entry))
    return found


def adopt_orphans():
    """Become the parent of daemons whose own parent exits, as PID 1 would."""
    try:
        import ctypes
        ctypes.CDLL(None, use_errno=True).prctl(36, 1, 0, 0, 0)  # PR_SET_CHILD_SUBREAPER
    except (ImportError, OSError, AttributeError):
        pass


class Daemon:
    """The process a Type=forking service leaves behind, used like a Popen."""

    def __init__(self, pid):
        self.pid = pid
        self.code = None

    def poll(self):
        if self.code is None:
            try:
                pid, status = os.waitpid(self.pid, os.WNOHANG)
                if pid:
                    self.code = os.waitstatus_to_exitcode(status)
            except ChildProcessError:
                # Not ours to wait for, so its exit code stays unknown.
                if not alive(self.pid):
                    self.code = 0
        return self.code


def send_signal(pids, number):
    for pid in pids:
        try:
            os.kill(pid, number)
        except OSError:
            pass


class Supervisor:
    """Runs one service: the process `systemctl --user start` leaves behind.

    Signals only wake its waits: a handler that itself waited for the child
    would block on the wait it interrupted. `own_group` says this process
    leads its own process group, which then stands in for the cgroup.
    """

    def __init__(self, name, own_group):
        self.name = name
        self.own_group = own_group
        self.stopping = False
        self.child = None
        self.pipe_signal = {}
        self.identity = {}
        self.wake, wake_end = os.pipe()
        self.ends = (self.wake, wake_end)
        for end in self.ends:
            os.set_blocking(end, False)
        self.old_wakeup = signal.set_wakeup_fd(wake_end, warn_on_full_buffer=False)
        self.old_handlers = {number: signal.signal(number, handler) for number, handler in (
            (signal.SIGTERM, self.request_stop), (signal.SIGINT, self.request_stop),
            (signal.SIGCHLD, lambda *_: None))}

    def close(self):
        for number, handler in self.old_handlers.items():
            signal.signal(number, handler)
        signal.set_wakeup_fd(self.old_wakeup)
        for end in self.ends:
            os.close(end)

    def request_stop(self, *_):
        self.stopping = True

    def wait_until(self, done, timeout=None, poll=None, alarms=()):
        """Sleep until `done()`, waking for signals, descriptors in `alarms`
        and every `poll` seconds."""
        deadline = None if timeout is None else time.monotonic() + timeout
        while not done():
            left = None if deadline is None else deadline - time.monotonic()
            if left is not None and left <= 0:
                return False
            waits = [t for t in (left, poll) if t is not None]
            select.select([self.wake, *alarms], [], [], min(waits) if waits else None)
            try:
                os.read(self.wake, 512)
            except BlockingIOError:
                pass
            if self.child:
                # A main process nobody waited for still looks alive to an
                # ExecStop command that is watching it.
                self.child.poll()
        return True

    def spawn(self, argv, env, cwd, **streams):
        try:
            who = {} if isinstance(argv, Privileged) else self.identity
            return subprocess.Popen(argv, env=env, cwd=cwd, **who, **streams)
        except OSError as error:
            print(f"{argv[0]}: {error.strerror}", file=sys.stderr)
            return None

    def run(self, lines, env, cwd, timeout=None, stopping=False):
        """Run commands in turn. One that isn't part of the stop itself ends
        early when the service is asked to stop."""
        for argv, ignore in lines:
            process = self.spawn(argv, env, cwd, **self.pipe_signal)
            code = EXIT_EXEC
            if process:
                def done(process=process):
                    return process.poll() is not None or (self.stopping and not stopping)

                self.wait_until(done, timeout)
                if process.poll() is None:
                    process.terminate()
                    if not self.wait_until(lambda process=process: process.poll() is not None, 2):
                        process.kill()
                code = process.wait()
            if self.stopping and not stopping:
                return 0
            if code and not ignore:
                return code
        return 0

    def end_processes(self, service):
        """KillMode=: what is left of the service gets a signal, then SIGKILL."""
        mode = last(service, "KillMode", "control-group")
        if mode == "none":
            return

        def main():
            return [self.child.pid] if self.child and self.child.poll() is None else []

        def everything():
            daemons = children(os.getpid()) if isinstance(self.child, Daemon) else []
            return sorted({*main(), *daemons, *(group_members(os.getpid()) if self.own_group else [])})

        targets = everything if mode == "control-group" else main
        send_signal(targets(), signal_number(last(service, "KillSignal", "SIGTERM")))
        # Only a child's death wakes the wait; its descendants are polled for.
        if not self.wait_until(lambda: not targets(), stop_timeout(service), poll=0.05):
            send_signal(targets(), signal.SIGKILL)
        if mode == "mixed":
            send_signal(everything(), signal.SIGKILL)
        if self.child:
            self.wait_until(lambda: self.child.poll() is not None, 2)

    def daemon(self, service):
        """The main process of a Type=forking service whose first one has left."""
        file = specifiers(last(service, "PIDFile", ""), self.name)
        found, seen = [], []

        def appeared():
            if file:
                try:
                    pid = int((RUNTIME / file).read_text())
                except (OSError, ValueError):
                    return False
                found[:] = [pid] if alive(pid) else []
            else:
                # One seen twice, not a step of a daemon forking twice.
                now = children(os.getpid())
                found[:] = [pid for pid in now if pid in seen][:1]
                seen[:] = now
            return bool(found)

        self.wait_until(lambda: appeared() or self.stopping, 5, poll=0.1)
        return Daemon(found[0]) if found else None

    def finish(self, status):
        set_status(self.name, status)
        for kind in ("main", "pid"):
            path = state_path(self.name, kind)
            try:
                if kind == "main" or path.read_text().strip() == str(os.getpid()):
                    path.unlink()
            except OSError:
                pass
        collect(self.name)
        return 1 if status == "failed" else 0

    def serve(self):
        name = self.name
        unit = parse_unit(name)
        if unit is None:
            return self.finish("failed")
        service = unit.get("Service", {})
        self.pipe_signal = pipe_signal(service)
        env = service_env(unit, name, manager_env())
        if env is None:
            print(f"{name}: a required EnvironmentFile is missing", file=sys.stderr)
            return self.finish("failed")
        cwd = working_directory(service, name)
        try:
            self.identity = prepare(service, name, env)
        except OSError as error:
            print(f"{name}: {error.strerror or error}", file=sys.stderr)
            return self.finish("failed")
        forking = last(service, "Type", "simple") == "forking"
        if forking:
            adopt_orphans()
        delay = parse_timespan(last(service, "RestartSec", "0.1"), default=0.1)
        limit = last(service, "RuntimeMaxSec", "infinity")
        limit = None if limit == "infinity" else parse_timespan(limit, default=None)

        def lines(key):
            return command_lines(unit, key, name, env)

        def stopped(key):
            self.run(lines(key), env, cwd, stop_timeout(service), stopping=True)

        if not lines("ExecStart"):
            return self.finish("failed")
        failures = 0
        while True:
            # These belong to every start, automatic restarts included.
            if self.run(lines("ExecCondition"), env, cwd):
                return self.finish("inactive")
            code = self.run(lines("ExecStartPre"), env, cwd)
            started = time.monotonic()
            if not code and not self.stopping:
                argv, ignore = lines("ExecStart")[-1]
                self.child = self.spawn(argv, env, cwd, **exec_options(service))
                if self.child is None:
                    code = EXIT_EXEC
                else:
                    if forking:
                        self.wait_until(lambda: self.stopping or self.child.poll() is not None)
                        code = self.child.poll() or 0
                        self.child = (self.daemon(service) if not code else None) or self.child
                    env["MAINPID"] = str(self.child.pid)
                    state_path(name, "main").write_text(env["MAINPID"])
                    if not code:
                        set_status(name, "active")
                        code = self.run(lines("ExecStartPost"), env, cwd)
                    if not code:
                        # A daemon that isn't a child of ours sends no signal.
                        poll = 2 if isinstance(self.child, Daemon) else None
                        if not self.wait_until(lambda: self.stopping or self.child.poll() is not None,
                                               limit, poll=poll):
                            print(f"{name}: RuntimeMaxSec= reached", file=sys.stderr)
                            code = 1
                        code = code or self.child.poll() or 0
                        code = 0 if ignore else code
            if self.stopping:
                stopped("ExecStop")
                self.end_processes(service)
                stopped("ExecStopPost")
                return self.finish("inactive")
            again = should_restart(service, code)
            if again or (self.child and self.child.poll() is None):
                self.end_processes(service)
            stopped("ExecStopPost")
            self.child = None
            env.pop("MAINPID", None)
            if not again:
                return self.finish("inactive" if clean_exit(service, code) else "failed")
            failures = failures + 1 if time.monotonic() - started < 10 else 0
            if failures > 5:
                return self.finish("failed")
            self.wait_until(lambda: self.stopping, delay)
            if self.stopping:
                return self.finish("inactive")


def supervise(name, own_group=False):
    """Body of the supervisor process of a service or timer."""
    STATE.mkdir(parents=True, exist_ok=True)
    supervisor = (TimerSupervisor if name.endswith(".timer") else Supervisor)(name, own_group)
    try:
        return supervisor.serve()
    finally:
        supervisor.close()


def collect(name):
    """Forget a unit systemd-run made once it is done. One that failed stays
    to be looked at, unless --collect asked otherwise."""
    file = TRANSIENT / name
    timer = name.rpartition(".")[0] + ".timer"
    if not file.is_file() or status_of(name) == "active" or (timer != name and read_pid(timer)):
        return
    mode = last((parse_unit(name) or {}).get("Unit", {}), "CollectMode", "inactive")
    if status_of(name) == "failed" and mode != "inactive-or-failed":
        return
    for path in (file, *(state_path(name, kind) for kind in ("state", "next", "log"))):
        try:
            # What it printed is worth keeping for the rest of the session.
            if path.suffix != ".log" or not path.stat().st_size:
                path.unlink()
        except OSError:
            pass


CALENDAR_NAMES = {
    "minutely": "*-*-* *:*:00", "hourly": "*-*-* *:00:00", "daily": "*-*-* 00:00:00",
    "weekly": "Mon *-*-* 00:00:00", "monthly": "*-*-01 00:00:00", "quarterly": "*-01,04,07,10-01 00:00:00",
    "semiannually": "*-01,07-01 00:00:00", "semi-annually": "*-01,07-01 00:00:00",
    "biannually": "*-01,07-01 00:00:00", "bi-annually": "*-01,07-01 00:00:00",
    "yearly": "*-01-01 00:00:00", "annually": "*-01-01 00:00:00", "anually": "*-01-01 00:00:00",
}
WEEKDAYS = ("mon", "tue", "wed", "thu", "fri", "sat", "sun")


class Calendar:
    """An OnCalendar= expression, see systemd.time(7)."""

    def __init__(self, text):
        words = CALENDAR_NAMES.get(text.strip().lower(), text.strip()).replace(", ", ",").split()
        self.zone = None
        if not words:
            raise ValueError(text)
        if len(words) > 1 and re.match(r"[A-Za-z]", words[-1]):
            from zoneinfo import ZoneInfo
            zone = words.pop()
            try:
                self.zone = timezone.utc if zone == "UTC" else ZoneInfo(zone)
            except Exception:
                raise ValueError(text) from None
        self.weekdays = self.weekday_set(words.pop(0)) if words and words[0][0].isalpha() else set(range(7))
        date = words.pop(0) if words and ":" not in words[0] else "*-*-*"
        clock = words.pop(0) if words else "00:00:00"
        match = re.match(r"^(?:([^-~]+)-)?([^-~]+)([-~])([^-~]+)$", date)
        clock = clock.split(":")
        if words or not match or len(clock) not in (2, 3):
            raise ValueError(text)
        year, month, separator, day = match.groups()
        self.from_end = separator == "~"
        self.years = self.values(year or "*", 1970, 2199)
        self.months = self.values(month, 1, 12)
        self.days = self.values(day, 1, 31)
        self.hours, self.minutes, self.seconds = (
            self.values(part, 0, top) for part, top in zip((*clock, "00")[:3], (23, 59, 59)))

    @staticmethod
    def weekday_set(text):
        days = set()
        for part in text.rstrip(",").split(","):
            ends = [WEEKDAYS.index(end[:3].lower()) for end in re.split(r"\.\.|-", part)]
            if len(ends) > 2:
                raise ValueError(text)
            day = ends[0]
            days.add(day)
            while day != ends[-1]:
                day = (day + 1) % 7
                days.add(day)
        return days

    @staticmethod
    def values(text, low, high):
        found = set()
        for part in text.split(","):
            match = re.match(r"^(?:\*|(\d+)(?:\.\.(\d+))?)(?:/(\d+))?$", part)
            if not match:
                raise ValueError(text)
            first, end, step = (int(number) if number else None for number in match.groups())
            start = low if first is None else first
            stop = end if end is not None else (high if first is None or step else start)
            if not low <= start <= stop <= high or step == 0:
                raise ValueError(text)
            found.update(range(start, stop + 1, step or 1))
        return sorted(found)

    def after(self, moment):
        """The first match later than `moment` (seconds since 1970), or None."""
        now = datetime.fromtimestamp(moment, self.zone)
        for year in self.years:
            for month in self.months if year >= now.year else ():
                if (year, month) < (now.year, now.month):
                    continue
                first = datetime(year, month, 1, tzinfo=self.zone)
                length = ((first + timedelta(days=31)).replace(day=1, tzinfo=None) - first.replace(tzinfo=None)).days
                for day in sorted(length + 1 - d for d in self.days) if self.from_end else self.days:
                    if not 1 <= day <= length or (year, month, day) < (now.year, now.month, now.day):
                        continue
                    date = first.replace(day=day)
                    if date.weekday() not in self.weekdays:
                        continue
                    today = date.date() == now.date()
                    for hour in self.hours:
                        # The hour before too: clocks may have gone back.
                        if today and hour < now.hour - 1:
                            continue
                        for minute in self.minutes:
                            for second in self.seconds:
                                time_ = date.replace(hour=hour, minute=minute, second=second).timestamp()
                                if time_ > moment:
                                    return time_
        return None


BOOT_CLOCK = getattr(time, "CLOCK_BOOTTIME", getattr(time, "CLOCK_MONOTONIC", None))
# Those counted from a fixed moment, which can pass only once.
ONCE = ("OnActiveSec", "OnBootSec", "OnStartupSec")
SPANS = (*ONCE, "OnUnitActiveSec", "OnUnitInactiveSec")
# Those that wait for something to happen, for as long as the timer runs.
EVENTS = ("OnClockChange", "OnTimezoneChange")
LOCALTIME = Path("/etc/localtime")


def boot_time():
    """Seconds on a clock that also runs while the device sleeps, so a timer
    set for ten minutes is not late by however long the screen was off."""
    return time.clock_gettime(BOOT_CLOCK)


def session_start():
    """When this session began, which stands in for boot and login."""
    path = STATE / "started"
    try:
        return float(path.read_text())
    except (OSError, ValueError):
        STATE.mkdir(parents=True, exist_ok=True)
        path.write_text(str(boot_time()))
        return boot_time()


def timer_triggers(unit):
    """([(base, seconds)], [Calendar], [event]) of a timer. Raises ValueError."""
    timer = unit.get("Timer", {})
    spans = [(key, parse_timespan(raw, default=None)) for key in SPANS for raw in timer.get(key, [])]
    if any(seconds is None for _, seconds in spans):
        raise ValueError("timer value")
    return (spans, [Calendar(raw) for raw in timer.get("OnCalendar", [])],
            [event for event in EVENTS if truthy(last(timer, event, "no"))])


class Alarm:
    """Wakes a select() at a moment on a clock, also after a sleep or when the
    clock is set."""

    def __init__(self, clock):
        self.fd = None
        try:
            self.fd = os.timerfd_create(clock, flags=os.TFD_NONBLOCK | os.TFD_CLOEXEC)
        except (AttributeError, OSError):
            pass
        self.watch_clock = getattr(os, "TFD_TIMER_CANCEL_ON_SET", 0) if clock != BOOT_CLOCK else 0

    def set(self, moment):
        """False when the clock was set since the alarm was last looked at,
        so that `moment` may no longer be the right one."""
        try:
            if self.fd is not None:
                os.timerfd_settime(self.fd, flags=os.TFD_TIMER_ABSTIME | self.watch_clock,
                                   initial=max(moment, 0.001) if moment is not None else 0)
        except OSError as error:
            if error.errno != errno.ECANCELED:
                raise
            return False
        return True

    def clear(self):
        try:
            os.read(self.fd, 8)
        except OSError:
            pass


class Changes:
    """Notices what EVENTS stand for. An Alarm on the wall clock wakes its
    owner for the first; `fd`, if it could be had, does for the second."""

    def __init__(self, events):
        self.clock, self.zone = ("OnClockChange" in events), ("OnTimezoneChange" in events)
        self.fd = self.watch() if self.zone else None
        self.offset, self.place = self.clock_offset(), self.time_zone()

    @staticmethod
    def watch():
        import ctypes
        libc = ctypes.CDLL(None, use_errno=True)
        fd = libc.inotify_init1(os.O_NONBLOCK | os.O_CLOEXEC)
        # IN_CLOSE_WRITE | IN_MOVED_TO | IN_CREATE. The folder, since the link
        # itself is replaced.
        if fd >= 0 and libc.inotify_add_watch(fd, os.fsencode(LOCALTIME.parent), 0x8 | 0x80 | 0x100) >= 0:
            return fd
        if fd >= 0:
            os.close(fd)
        return None

    @staticmethod
    def clock_offset():
        """Moves only when the clock is set, or when the device slept, which
        stops the monotonic clock. systemd counts both as a change."""
        return time.time() - time.monotonic()

    @staticmethod
    def time_zone():
        """None while the link is being replaced."""
        try:
            info = LOCALTIME.lstat()
            return os.readlink(LOCALTIME) if LOCALTIME.is_symlink() else (info.st_ino, info.st_mtime_ns)
        except OSError:
            return None

    def happened(self):
        """Whether there was a change since the last call."""
        if self.fd is not None:
            try:
                os.read(self.fd, 65536)
            except OSError:
                pass
        offset, place = self.clock_offset(), self.time_zone() or self.place
        # Reading two clocks takes a moment, so a tiny difference means nothing.
        changed = (self.clock and abs(offset - self.offset) > 0.5) or (self.zone and place != self.place)
        self.offset, self.place = offset, place
        return changed


class TimerSupervisor(Supervisor):
    """Waits for one timer: what `systemctl start NAME.timer` leaves behind."""

    def stamp(self):
        """Where systemd too notes the last run of a Persistent= timer."""
        base = Path("/var/lib") if SYSTEM else Path(os.environ.get("XDG_DATA_HOME") or HOME / ".local/share")
        return base / "systemd/timers" / f"stamp-{self.name}"

    def note(self, next_time, last_time):
        path = state_path(self.name, "next")
        temporary = path.with_suffix(".new")
        temporary.write_text(json.dumps({"next": next_time and int(next_time * 1e6),
                                         "last": last_time and int(last_time * 1e6)}))
        temporary.replace(path)

    def serve(self):
        unit = parse_unit(self.name) or {}
        timer = unit.get("Timer", {})
        try:
            spans, calendars, events = timer_triggers(unit)
        except ValueError as error:
            print(f"{self.name}: cannot parse {error}", file=sys.stderr)
            return self.finish("failed")
        service = activated_unit(self.name, unit)
        persistent = truthy(last(timer, "Persistent", "no")) and calendars
        spread = parse_timespan(last(timer, "RandomizedDelaySec", "0"), default=0.0)
        began, last_boot, last_wall, seen = boot_time(), None, None, time.time()
        if persistent:
            try:
                last_wall = seen = min(seen, self.stamp().stat().st_mtime)
            except OSError:
                self.touch_stamp()
        bases = {"OnActiveSec": began, "OnBootSec": session_start(), "OnStartupSec": session_start(),
                 "OnUnitActiveSec": began if status_of(service) == "active" else None}
        alarms = [Alarm(BOOT_CLOCK), Alarm(getattr(time, "CLOCK_REALTIME", 0))]
        changes = Changes(events)
        wakers = [*(alarm.fd for alarm in alarms), *([changes.fd] if changes.zone else [])]
        descriptors = [fd for fd in wakers if fd is not None]
        set_status(self.name, "active")
        while not self.stopping:
            delay = random.uniform(0, spread) if spread else 0
            due_boot = min((bases[key] + seconds + delay for key, seconds in spans if bases.get(key) is not None),
                           default=None)
            left = []
            while not self.stopping:
                if hasattr(time, "tzset"):
                    time.tzset()
                if changes.happened():
                    break
                if seen > time.time() + 60:
                    # The clock was set back.
                    seen = time.time()
                due_wall = min(filter(None, (calendar.after(seen) for calendar in calendars)), default=None)
                due_wall = due_wall and due_wall + delay
                left = [moment - now for moment, now in ((due_boot, boot_time()), (due_wall, time.time()))
                        if moment is not None]
                soonest = min(left, default=None)
                if soonest is None and not events or soonest is not None and soonest <= 0:
                    break
                self.note(None if soonest is None else due_wall
                          if due_wall and due_wall - time.time() <= soonest else time.time() + soonest, last_wall)
                # An alarm hears of a clock change only while it is set.
                if not all([alarm.set(moment) for alarm, moment in
                            zip(alarms, (due_boot, due_wall or (time.time() + 1e8 if changes.clock else None)))]):
                    continue
                # What has nothing to wake for it is looked at once a minute.
                self.wait_until(lambda: self.stopping or select.select(descriptors, [], [], 0)[0],
                                None if len(descriptors) == len(wakers) else
                                min(60, max(60 if soonest is None else soonest, 0.01)), alarms=descriptors)
                for alarm in alarms:
                    if alarm.fd is not None:
                        alarm.clear()
            if self.stopping or not (left or events):
                break
            last_boot, last_wall = boot_time(), time.time()
            seen = last_wall
            spans = [(key, seconds) for key, seconds in spans
                     if key not in ONCE or bases[key] + seconds + delay > last_boot]
            if persistent:
                self.touch_stamp()
            self.note(None, last_wall)
            job = subprocess.Popen([sys.executable, "-I", os.path.abspath(sys.argv[0]),
                                    *([] if SYSTEM else ["--user"]), "start", service],
                                   stdin=subprocess.DEVNULL, start_new_session=True)
            self.wait_until(lambda: self.stopping or job.poll() is not None)
            bases["OnUnitActiveSec"] = last_boot
            if any(key == "OnUnitInactiveSec" for key, _ in spans):
                self.wait_until(lambda: self.stopping or status_of(service) != "active", poll=5)
                bases["OnUnitInactiveSec"] = boot_time()
        elapsed = not self.stopping and truthy(last(timer, "RemainAfterElapse", "yes"))
        code = self.finish("active" if elapsed else "inactive")
        collect(service)
        return code

    def touch_stamp(self):
        try:
            self.stamp().parent.mkdir(parents=True, exist_ok=True)
            self.stamp().touch()
        except OSError as error:
            print(f"{self.name}: {error}", file=sys.stderr)


def activated_unit(name, unit=None):
    """The unit a timer starts."""
    unit = parse_unit(name) or {} if unit is None else unit
    return specifiers(last(unit.get("Timer", {}), "Unit", name.rpartition(".")[0] + ".service"), name)


def timer_times(name):
    """When a timer runs next and last ran, in microseconds since 1970."""
    try:
        times = json.loads(state_path(name, "next").read_text())
    except (OSError, ValueError):
        times = {}
    return times.get("next") if read_pid(name) else None, times.get("last")


def span_text(microseconds):
    """A span as list-timers writes it: its two largest units."""
    seconds, parts = int(microseconds / 1e6), []
    for size, label in ((86400 * 7, "w"), (86400, "day"), (3600, "h"), (60, "min"), (1, "s")):
        count, seconds = divmod(seconds, size)
        if count:
            parts.append(f"{count} {label}s" if label == "day" and count > 1 else
                         f"{count} day" if label == "day" else f"{count}{label}")
    return " ".join(parts[:2]) or "0"


def list_timers(names, output, legend, everything):
    now = time.time() * 1e6
    rows = []
    for name in names:
        upcoming, previous = timer_times(name)
        if everything or status_of(name) == "active":
            rows.append((upcoming, previous, name, activated_unit(name)))
    rows.sort(key=lambda row: (row[0] is None, row[0] or 0, row[2]))
    if output.startswith("json"):
        print(json.dumps([{
            "next": upcoming, "left": upcoming and max(int(upcoming - now), 0),
            "last": previous, "passed": previous and max(int(now - previous), 0),
            "unit": name, "activates": service} for upcoming, previous, name, service in rows],
            indent=8 if output == "json-pretty" else None, separators=None if output == "json-pretty" else (",", ":")))
        return

    def moment(value):
        return time.strftime("%a %Y-%m-%d %H:%M:%S %Z", time.localtime(value / 1e6)) if value else "-"

    table = [("NEXT", "LEFT", "LAST", "PASSED", "UNIT", "ACTIVATES")] if legend else []
    table += [(moment(upcoming), span_text(max(upcoming - now, 0)) if upcoming else "-",
               moment(previous), span_text(now - previous) + " ago" if previous else "-", name, service)
              for upcoming, previous, name, service in rows]
    widths = [max(map(len, column)) for column in zip(*table)]
    for row in table:
        print(" ".join(cell.ljust(width) for cell, width in zip(row, widths)).rstrip())
    if legend:
        print(f"\n{len(rows)} timers listed.")
        if not everything:
            print("Pass --all to see loaded but inactive timers, too.")


class Refused(Exception):
    """A systemd-run request that cannot be met; its text says why."""


# Settings a transient service may have: those its supervisor honours, and
# those about ordering, naming and grouping that mean nothing without a manager.
HONOURED = {"Type", "Restart", "RestartSec", "RemainAfterExit", "KillMode", "KillSignal", "TimeoutStopSec", "TimeoutSec",
            "SuccessExitStatus", "RestartPreventExitStatus", "IgnoreSIGPIPE", "RuntimeMaxSec", "Environment",
            "EnvironmentFile", "UnsetEnvironment", "WorkingDirectory", "ExecCondition", "ExecStartPre", "ExecStartPost",
            "ExecStop", "ExecStopPost", "RuntimeDirectory", "StateDirectory", "CacheDirectory", "LogsDirectory",
            "ConfigurationDirectory", "StandardInput", "StandardOutput", "StandardError"}
LABELS = {"After", "Before", "PartOf", "Wants", "SourcePath", "Documentation", "SyslogIdentifier", "Slice", "OOMPolicy",
          "ExitType", "SendSIGHUP"}
LIMITS = re.compile(r"^(Memory|CPU|StartupCPU|IO|StartupIO|Tasks|ManagedOOM|OOMScoreAdjust$|Delegate$)|Accounting$")
TIMER_SETTINGS = {*SPANS, *EVENTS, "OnCalendar", "Persistent", "RandomizedDelaySec", "RemainAfterElapse", "AccuracySec"}


def transient_units(args):
    """The timer and service a systemd-run command line describes: (name,
    timer text, service text or None, quiet)."""
    sections = {"Unit": [], "Service": [], "Timer": []}
    given = {"env": {}}
    name = description = None
    nice = None
    quiet = remain = False
    collected = False

    def setting(text):
        key, equals, value = text.partition("=")
        if not equals or "\n" in value:
            raise Refused(f"Not an assignment: {text}")
        if key == "Description":
            return "Unit", key, value
        if key == "CollectMode":
            return "Unit", key, value
        if key == "Nice":
            return "Nice", key, value
        if LIMITS.search(key):
            print(f"Portal: Android manages resources; not applied: {text}", file=sys.stderr)
        elif key in HONOURED or (SYSTEM and key in ("User", "Group", "SupplementaryGroups")):
            if key.startswith("Standard") and value not in ("null", "inherit", "journal", "syslog", "kmsg"):
                raise Refused(f"option requires a systemd manager: --property={text}")
            return "Service", key, value
        elif key not in LABELS:
            raise Refused(f"option requires a systemd manager: --property={text}")
        return None

    def escaped(value):
        return value.replace("%", "%%")

    long_names = {"-p": "--property", "-E": "--setenv", "-u": "--unit", "-q": "--quiet", "-G": "--collect",
                  "-d": "--same-dir", "-r": "--remain-after-exit", "-P": "--pipe", "-t": "--pty", "-S": "--shell"}
    valued = {"--property", "--setenv", "--unit", "--description", "--working-directory", "--nice", "--service-type",
              "--slice", "--background", "--uid", "--gid", "--timer-property", "--job-mode",
              *("--" + kind for kind in TIMER_OPTIONS)}
    args = list(args)
    while args and args[0].startswith("-") and args[0] != "-":
        option = args.pop(0)
        if option == "--":
            break
        value = None
        if option.startswith("--"):
            option, equals, value = option.partition("=")
            value = value if equals else None
        elif len(option) > 2:
            # Joined short options: -qGp Nice=3, -pNice=3.
            option, rest = option[:2], option[2:]
            if long_names.get(option) in valued:
                value = rest
            else:
                args.insert(0, "-" + rest)
        option = long_names.get(option, option)
        if option in valued and value is None:
            if not args:
                raise Refused(f"{option} requires an argument")
            value = args.pop(0)
        if option[2:] in TIMER_OPTIONS:
            sections["Timer"].append((TIMER_OPTIONS[option[2:]], value))
        elif option in ("--on-clock-change", "--on-timezone-change"):
            sections["Timer"].append(({"--on-clock-change": "OnClockChange"}.get(option, "OnTimezoneChange"), "yes"))
        elif option == "--timer-property":
            key, equals, setting_value = value.partition("=")
            if not equals or key not in TIMER_SETTINGS or "\n" in setting_value:
                raise Refused(f"option requires a systemd manager: --timer-property={value}")
            sections["Timer"].append((key, setting_value))
        elif option == "--unit":
            name = value.rpartition(".")[0] if value.endswith((".timer", ".service")) else value
            if not re.match(r"^[A-Za-z0-9:_.\\@-]+$", name) or name.startswith("."):
                raise Refused(f"Unit name {value} is not valid.")
        elif option == "--description":
            description = value
        elif option == "--setenv":
            key, equals, content = value.partition("=")
            if not re.match(r"^[A-Za-z_][A-Za-z0-9_]*$", key):
                raise Refused(f"Not a variable: {value}")
            if equals or key in os.environ:
                given["env"][key] = content if equals else os.environ[key]
        elif option == "--same-dir":
            sections["Service"].append(("WorkingDirectory", escaped(os.getcwd())))
        elif option == "--working-directory":
            sections["Service"].append(("WorkingDirectory", escaped(value)))
        elif option == "--remain-after-exit":
            remain = True
        elif option in ("--uid", "--gid") and SYSTEM:
            sections["Service"].append(({"--uid": "User", "--gid": "Group"}[option], value))
        elif option in ("--property", "--nice", "--service-type"):
            text = {"--nice": "Nice=", "--service-type": "Type="}.get(option, "") + value
            found = setting(text)
            if found and found[0] == "Nice":
                if not re.match(r"^[-+]?\d+$", found[2]):
                    raise Refused(f"Not a priority: {found[2]}")
                nice = found[2]
            elif found:
                sections[found[0]].append((found[1], escaped(found[2])))
        elif option in ("--quiet",):
            quiet = True
        elif option == "--collect":
            collected = True
        elif option == "--expand-environment":
            given["expand"] = truthy(value or "yes")
        elif option in ("--scope", "--wait", "--pipe", "--pty", "--pty-late", "--shell"):
            raise Refused(f"{option} may not be combined with a timer.")
        elif option not in ("--user", "--system", "--no-block", "--no-ask-password", "--slice", "--slice-inherit",
                            "--background", "--job-mode", "--send-sighup", "--ignore-failure", "--no-pager"):
            raise Refused(f"option requires a systemd manager: {option}")
    try:
        triggers = timer_triggers({"Timer": as_section(sections["Timer"])})
    except ValueError as error:
        raise Refused(f"Failed to parse calendar or timer value: {error}") from None
    if not any(triggers):
        raise Refused("A timer needs a time: --on-active=, --on-calendar= or another --on option.")
    if name is None:
        name = f"run-p{os.getpid()}-i{random.randrange(1 << 32)}"
    exists = find_unit(name + ".service") is not None
    if not args and not exists:
        raise Refused("Command line to execute required.")
    if status_of(name + ".timer") == "active" or find_unit(name + ".timer") or (args and exists):
        raise Refused(f"Failed to start transient timer unit: Unit {name}.timer was already loaded or has a fragment file.")
    if collected:
        sections["Unit"].append(("CollectMode", "inactive-or-failed"))
    description = description or " ".join(args).replace("\n", " ") or name

    def text(section):
        items = [*sections["Unit"], ("Description", escaped(description))]
        body = [*(f"{key}={value}" for key, value in items), f"[{section}]"]
        return "\n".join(["[Unit]", *body, *(f"{key}={value}" for key, value in sections[section])]) + "\n"

    sections["Timer"].insert(0, ("RemainAfterElapse", "no"))
    if not args:
        return name, text("Timer"), None, quiet
    program = shutil.which(args[0], path=given["env"].get("PATH") or os.environ.get("PATH"))
    if not program:
        raise Refused(f"Failed to find executable {args[0]}: No such file or directory")
    given["exec"] = [*(["/usr/bin/nice", "-n", nice] if nice else []), os.path.abspath(program), *args[1:]]
    sections["Service"].append(("X-Portal-Transient", json.dumps(given)))
    if remain:
        sections["Service"].append(("RemainAfterExit", "yes"))
    return name, text("Timer"), text("Service"), quiet


TIMER_OPTIONS = {"on-active": "OnActiveSec", "on-boot": "OnBootSec", "on-startup": "OnStartupSec",
                 "on-unit-active": "OnUnitActiveSec", "on-unit-inactive": "OnUnitInactiveSec",
                 "on-calendar": "OnCalendar"}


def as_section(settings):
    section = {}
    for key, value in settings:
        section.setdefault(key, []).append(value)
    return section


def run_timer(args):
    """`systemd-run` with a timer option."""
    if SYSTEM and os.geteuid() != 0:
        print("Portal: only root can make system timers. Use --user, or sudo.", file=sys.stderr)
        return 1
    try:
        name, timer, service, quiet = transient_units(args)
    except Refused as error:
        print(f"Portal: {error}", file=sys.stderr)
        return 2
    TRANSIENT.mkdir(parents=True, exist_ok=True)
    for suffix, text in ((".service", service), (".timer", timer)):
        if text is not None:
            path = TRANSIENT / (name + suffix)
            # It may hold secrets from the command line or the environment.
            with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as file:
                file.write(text)
    code = start(name + ".timer")
    if not code and not quiet:
        print(f"Running timer as unit: {name}.timer\nWill run service as unit: {name}.service", file=sys.stderr)
    return code


def install_links(name):
    """The folders in which [Install] wants this unit linked."""
    install = (parse_unit(name) or {}).get("Install", {})
    return [f"{target}.{kind}" for key, kind in (("WantedBy", "wants"), ("RequiredBy", "requires"))
            for value in install.get(key, []) for target in value.split()]


def target_members(target):
    members = []
    for directory in SEARCH:
        for kind in ("wants", "requires"):
            d = directory / f"{target}.{kind}"
            if d.is_dir():
                members += [p.name for p in sorted(d.iterdir())]
    unit = parse_unit(target) or {}
    for key in ("Wants", "Requires"):
        for v in unit.get("Unit", {}).get(key, []):
            members += v.split()
    seen = []
    for m in members:
        if m not in seen:
            seen.append(m)
    return seen


LOG_LIMIT = 1 << 20
AUTOSTART_TARGET = "xdg-desktop-autostart.target"
FIELD_CODE = re.compile(r"%([fFuUdDnNickvm%])")


def desktop_entry(path):
    entry = {}
    section = None
    for raw in path.read_text(encoding="utf-8", errors="replace").splitlines():
        line = raw.strip()
        if line.startswith("["):
            section = line
        elif section == "[Desktop Entry]" and "=" in line and not line.startswith("#"):
            key, value = line.split("=", 1)
            entry.setdefault(key.strip(), value.strip())
    return entry


def autostart_argv(entry, env):
    """argv for an autostart entry, or None when systemd would skip it."""
    if entry.get("Type", "Application") != "Application" or truthy(entry.get("Hidden", "")):
        return None
    # The phases of GNOME's own startup are left out, as systemd does.
    if truthy(entry.get("X-systemd-skip", "")) or entry.get("X-GNOME-Autostart-Phase"):
        return None
    if entry.get("X-GNOME-Autostart-enabled", "true").lower() in ("false", "0", "no"):
        return None
    desktops = [d for d in env.get("XDG_CURRENT_DESKTOP", "").split(":") if d]
    only = [d for d in entry.get("OnlyShowIn", "").split(";") if d]
    if only and not set(only) & set(desktops):
        return None
    if set(d for d in entry.get("NotShowIn", "").split(";") if d) & set(desktops):
        return None
    search_path = env.get("PATH") or "/usr/bin"
    if entry.get("TryExec") and not shutil.which(entry["TryExec"], path=search_path):
        return None
    try:
        argv = shlex.split(entry.get("Exec", ""))
    except ValueError:
        return None
    # An autostarted entry gets no files, so its field codes are empty.
    expanded = [FIELD_CODE.sub(lambda m: "%" if m.group(1) == "%" else "", a) for a in argv]
    argv = [new for old, new in zip(argv, expanded) if new or not old]
    return argv if argv and shutil.which(argv[0], path=search_path) else None


def run_autostart():
    """XDG autostart, with the user's entries hiding system ones of the same name."""
    marker = state_path(AUTOSTART_TARGET, "started")
    STATE.mkdir(parents=True, exist_ok=True)
    try:
        marker.touch(exist_ok=False)
    except FileExistsError:
        return
    env = manager_env()
    config_home = Path(env.get("XDG_CONFIG_HOME") or HOME / ".config")
    dirs = [config_home / "autostart"] + [Path(d) / "autostart" for d in
                                          (env.get("XDG_CONFIG_DIRS") or "/etc/xdg").split(":") if d]
    with open(STATE / "xdg-autostart.log", "ab", buffering=0) as log:
        launch_entries(dirs, env, log)


def launch_entries(dirs, env, log):
    seen = set()
    for directory in dirs:
        if not directory.is_dir():
            continue
        for path in sorted(directory.glob("*.desktop")):
            if path.name in seen:
                continue
            seen.add(path.name)
            try:
                entry = desktop_entry(path)
                argv = autostart_argv(entry, env)
            except OSError as error:
                log.write(f"failed {path}: {error}\n".encode())
                continue
            if argv is None:
                continue
            log.write(f"start {path}\n".encode())
            try:
                cwd = entry.get("Path", "")
                subprocess.Popen(argv, env=env, cwd=cwd if os.path.isdir(cwd) else str(HOME), stdin=subprocess.DEVNULL,
                                 stdout=log, stderr=log, start_new_session=True, restore_signals=False)
            except OSError as error:
                log.write(f"failed {path}: {error}\n".encode())


def start(name, started=None):
    started = started if started is not None else set()
    if name in started:
        return 0
    started.add(name)
    if provided(name):
        if SYSTEM and len(started) == 1:
            print(f"{name}: Portal runs this service itself.", file=sys.stderr)
        return 0
    if reason := done_elsewhere(name):
        # As something another unit wants, it is not worth a failure.
        if len(started) > 1:
            return 0
        print(f"Failed to start {name}: {reason}, so this service can't run in Portal.", file=sys.stderr)
        return 1
    if name == AUTOSTART_TARGET:
        run_autostart()
    if name.endswith(".target"):
        set_status(name, "active")
        # Reached before default.target on any systemd machine.
        implied = ["timers.target"] if name == "default.target" else []
        for member in implied + target_members(name):
            if not is_masked(member):
                start(member, started)
        return 0
    if not name.endswith((".service", ".timer")):
        return 0
    if is_masked(name):
        print(f"Failed to start {name}: Unit {name} is masked.", file=sys.stderr)
        return 1
    unit = parse_unit(name)
    if unit is None:
        print(f"Failed to start {name}: Unit {name} not found.", file=sys.stderr)
        return 5
    if name.endswith(".timer"):
        return start_timer(name, unit, len(started) == 1)
    service = unit.get("Service", {})
    kind = last(service, "Type", "simple")
    # A oneshot with RemainAfterExit=yes stays active without a process.
    if read_pid(name) or bus_pid(name) or (kind == "oneshot" and status_of(name) == "active"):
        return 0
    for v in unit.get("Unit", {}).get("Conflicts", []):
        for other in v.split():
            if other != name and other.endswith(".service") and status_of(other) == "active":
                stop(other)
    for key in ("Requires", "BindsTo", "Wants"):
        for v in unit.get("Unit", {}).get(key, []):
            for dep in v.split():
                if dep.endswith(".service") and not (key == "Wants" and is_masked(dep)):
                    start(dep, started)
    env = manager_env()
    if not conditions_hold(unit, name, env):
        set_status(name, "inactive")
        if SYSTEM and len(started) == 1:
            print(f"{name} was skipped: a condition in its unit file isn't met.", file=sys.stderr)
        return 0
    if kind == "oneshot":
        senv = service_env(unit, name, env)
        if senv is None:
            print(f"Failed to start {name}: a required EnvironmentFile is missing.", file=sys.stderr)
            set_status(name, "failed")
            return 1
        cwd = working_directory(service, name)
        try:
            options = {**exec_options(service), "identity": prepare(service, name, senv)}
        except OSError as error:
            print(f"Failed to start {name}: {error.strerror or error}", file=sys.stderr)
            set_status(name, "failed")
            return 1
        if run_all(command_lines(unit, "ExecCondition", name, senv), senv, cwd, **options):
            set_status(name, "inactive")
            return 0
        code = run_all([line for key in ("ExecStartPre", "ExecStart", "ExecStartPost")
                        for line in command_lines(unit, key, name, senv)], senv, cwd, **options)
        failed = not clean_exit(service, code)
        remain = truthy(last(service, "RemainAfterExit", "no"))
        set_status(name, "failed" if failed else ("active" if remain else "inactive"))
        collect(name)
        return 1 if failed else 0
    launch(name)
    return settled(name) if SYSTEM else 0


def start_timer(name, unit, named):
    if read_pid(name):
        return 0
    try:
        usable = any(timer_triggers(unit))
    except ValueError as error:
        print(f"Failed to start {name}: cannot parse {error}", file=sys.stderr)
        return 1
    if not usable:
        if named:
            print(f"Failed to start {name}: it has no time Portal can wait for.", file=sys.stderr)
        return 1 if named else 0
    if conditions_hold(unit, name, manager_env()):
        state_path(name, "next").unlink(missing_ok=True)
        launch(name)
        # Callers list timers next, and expect this one with its time.
        deadline = time.monotonic() + 5
        while read_pid(name) and not state_path(name, "next").exists() and time.monotonic() < deadline:
            time.sleep(0.02)
    return 0


def launch(name):
    """Leave a supervisor for this unit behind."""
    STATE.mkdir(parents=True, exist_ok=True)
    log_path = STATE / f"{name}.log"
    # No journal rotates it, so a restart starts a large one over.
    mode = "wb" if log_path.exists() and log_path.stat().st_size > LOG_LIMIT else "ab"
    set_status(name, "activating")
    ready, written = os.pipe()
    # A fork shares this process's memory with every other supervisor it
    # leaves behind, where a new interpreter each would cost 15 MB.
    gc.collect()
    gc.freeze()
    sys.stdout.flush()
    sys.stderr.flush()
    with open(log_path, mode, buffering=0) as log:
        pid = os.fork()
        if not pid:
            become_supervisor(name, log.fileno(), ready, written)
    os.close(ready)
    # The supervisor waits for this, so even one that ends at once finds, and
    # removes, its own pid file.
    state_path(name, "pid").write_text(str(pid))
    os.close(written)


def become_supervisor(name, log, ready, written):
    """The rest of a forked supervisor's life. Never returns."""
    code = 1
    try:
        os.setsid()
        os.close(written)
        os.read(ready, 1)
        os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
        os.dup2(log, 1)
        os.dup2(log, 2)
        os.closerange(3, 256)
        # forget_session() knows supervisors by this name.
        Path("/proc/self/comm").write_text(SUPERVISOR)
        # Whatever the caller had set up to be told about is not ours.
        for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP, signal.SIGCHLD):
            signal.signal(number, signal.SIG_DFL)
        code = supervise(name, own_group=True)
    except BaseException:
        traceback.print_exc()
    finally:
        sys.stdout.flush()
        sys.stderr.flush()
        os._exit(code)


def log_tail(name, lines):
    try:
        return state_path(name, "log").read_text(errors="replace").splitlines()[-lines:]
    except OSError:
        return []


def settled(name, seconds=30):
    """Watch a daemon start, to say why when it ends at once."""
    began = time.monotonic()
    state = "activating"
    while time.monotonic() - began < seconds:
        try:
            state = state_path(name, "state").read_text().strip()
        except OSError:
            pass
        if state in ("failed", "inactive") or (state == "active" and time.monotonic() - began > 1):
            break
        time.sleep(0.05)
    if state != "failed":
        return 0
    print(f"Job for {name} failed. Its last messages, from {state_path(name, 'log')}:", file=sys.stderr)
    for line in log_tail(name, 5):
        print("  " + line, file=sys.stderr)
    print("Services run here with an Android app's rights, so one that manages the kernel or hardware can't work.",
          file=sys.stderr)
    return 1


def stop(name):
    if provided(name):
        return 0
    if name.endswith(".target"):
        for member in target_members(name):
            stop(member)
        set_status(name, "inactive")
        return 0
    pid = read_pid(name)
    unit = parse_unit(name) or {}
    service = unit.get("Service", {})
    activated = activated_unit(name, unit) if name.endswith(".timer") else None
    if pid:
        send_signal([pid], signal.SIGTERM)
        # ExecStop, the kill and ExecStopPost may each take the timeout.
        deadline = time.monotonic() + 3 * stop_timeout(service) + 3
        while read_pid(name) and time.monotonic() < deadline:
            time.sleep(0.02)
        if read_pid(name):
            try:
                os.killpg(pid, signal.SIGKILL)
            except PermissionError:
                print(f"Failed to stop {name}: Permission denied", file=sys.stderr)
                return 1
            except OSError:
                pass
    elif owner := bus_pid(name):
        # The bus started it, so no supervisor will end it.
        send_signal([owner], signal.SIGTERM)
        deadline = time.monotonic() + stop_timeout(service)
        while bus_pid(name) == owner and time.monotonic() < deadline:
            time.sleep(0.05)
        if bus_pid(name) == owner:
            send_signal([owner], signal.SIGKILL)
    elif status_of(name) == "active" and service:
        # An active oneshot has no process, only commands that undo it.
        env = service_env(unit, name, manager_env()) or manager_env()
        for key in ("ExecStop", "ExecStopPost"):
            run_all(command_lines(unit, key, name, env), env, working_directory(service, name),
                    service_identity(service), **exec_options(service))
    for kind in ("pid", "main"):
        try:
            state_path(name, kind).unlink()
        except OSError:
            pass
    if status_of(name) in ("active", "activating"):
        set_status(name, "inactive")
    collect(name)
    if activated:
        collect(activated)
    return 0


def can_reload(name):
    return status_of(name) == "active" and bool((parse_unit(name) or {}).get("Service", {}).get("ExecReload"))


def reload(name):
    """Run ExecReload=. Like systemd, refuse a unit that has none."""
    if not can_reload(name):
        print(f"Failed to reload {name}: it is not active or has no ExecReload.", file=sys.stderr)
        return 1
    unit = parse_unit(name)
    env = service_env(unit, name, manager_env()) or manager_env()
    env["MAINPID"] = str(main_pid(name) or "")
    lines = command_lines(unit, "ExecReload", name, env)
    return 1 if run_all(lines, env, working_directory(unit["Service"], name), service_identity(unit["Service"]),
                        **exec_options(unit["Service"])) else 0


def is_enabled(name):
    if is_masked(name):
        return "masked"
    if (TRANSIENT / name).is_file():
        return "transient"
    if any((directory / folder / name).exists() for folder in install_links(name) for directory in SEARCH):
        return "enabled"
    unit = parse_unit(name)
    if unit is None:
        return None
    return "disabled" if unit.get("Install") else "static"


def mask(name):
    CONFIG.mkdir(parents=True, exist_ok=True)
    link = CONFIG / name
    if link.exists() and not link.is_symlink():
        print(f"Failed to mask unit: File {link} already exists.", file=sys.stderr)
        return 1
    if link.is_symlink():
        link.unlink()
    link.symlink_to("/dev/null")
    print(f"Created symlink '{link}' → '/dev/null'.", file=sys.stderr)
    return 0


def unmask(name):
    link = CONFIG / name
    if is_mask_link(link):
        link.unlink()
        print(f"Removed '{link}'.", file=sys.stderr)
    return 0


def enable(name):
    if is_masked(name):
        print(f"Failed to enable unit: Unit file {name} is masked.", file=sys.stderr)
        return 1
    unit = parse_unit(name)
    if unit is None:
        print(f"Failed to enable unit: Unit file {name} does not exist.", file=sys.stderr)
        return 1
    source = unit["__path__"][0]
    for folder in install_links(name):
        d = CONFIG / folder
        d.mkdir(parents=True, exist_ok=True)
        link = d / name
        if not link.exists():
            try:
                link.unlink()
            except OSError:
                pass
            link.symlink_to(source)
            print(f"Created symlink '{link}' → '{source}'.", file=sys.stderr)
    return 0


def disable(name):
    for folder in install_links(name):
        link = CONFIG / folder / name
        if link.is_symlink() or link.exists():
            link.unlink()
            print(f"Removed '{link}'.", file=sys.stderr)
    return 0


def show(name, properties):
    active = status_of(name)
    masked = is_masked(name)
    unit = None if masked else parse_unit(name)
    load_state = "masked" if masked else ("loaded" if unit else "not-found")
    values = {
        "Id": name, "Names": name, "LoadState": load_state,
        "ActiveState": active, "SubState": substate_of(name, active),
        "UnitFileState": is_enabled(name) or "", "MainPID": str(main_pid(name) or 0),
        "FragmentPath": unit["__path__"][0] if unit else ("/dev/null" if masked else ""),
        "Result": "success" if active != "failed" else "exit-code",
        "Description": specifiers(last((unit or {}).get("Unit", {}), "Description", name), name),
        "Job": "", "Type": (unit or {}).get("Service", {}).get("Type", ["simple"])[-1],
    }
    keys = properties or list(values)
    return [f"{k}={values.get(k, '')}" for k in keys]


def enabled_names():
    """The system services that start with the desktop."""
    try:
        return ENABLED.read_text().split()
    except OSError:
        return []


def note_enabled(names, wanted):
    known = enabled_names()
    changed = [n for n in known if n not in names] + (list(names) if wanted else [])
    if changed != known:
        ENABLED.parent.mkdir(parents=True, exist_ok=True)
        temporary = ENABLED.with_suffix(".new")
        temporary.write_text("".join(n + "\n" for n in changed))
        temporary.replace(ENABLED)


def change_files(command, units, now):
    """enable, disable, mask... of system units. The distribution's own client
    edits the links, which needs no running manager."""
    code = subprocess.call([REAL, command, *units], env={**os.environ, "SYSTEMD_OFFLINE": "1"})
    if code:
        return code
    units = [main_name(u) for u in units]
    if command in ("enable", "reenable"):
        for u in units:
            if reason := done_elsewhere(u):
                print(f"{u}: {reason}, so this service won't start in Portal.", file=sys.stderr)
        note_enabled([u for u in units if not done_elsewhere(u) and not provided(u)], True)
    elif command in ("disable", "mask"):
        note_enabled(units, False)
    if now:
        for u in units:
            code |= start(u) if command in ("enable", "reenable") else stop(u)
    return code


def status_text(name):
    active = status_of(name)
    unit = None if is_masked(name) else parse_unit(name)
    title = last((unit or {}).get("Unit", {}), "Description", "")
    load = (f"loaded ({unit['__path__'][0]}; {is_enabled(name)})" if unit else
            "masked" if is_masked(name) else "not-found")
    lines = [f"● {name}" + (f" - {specifiers(title, name)}" if title else ""), f"     Loaded: {load}",
             f"     Active: {active} ({substate_of(name, active)})"]
    if name.endswith(".timer") and active == "active":
        upcoming = timer_times(name)[0]
        lines.append("    Trigger: " + (time.strftime("%a %Y-%m-%d %H:%M:%S %Z", time.localtime(upcoming / 1e6))
                                       if upcoming else "n/a"))
    elif pid := main_pid(name):
        lines.append(f"   Main PID: {pid}")
    if reason := (None if provided(name) else done_elsewhere(name)):
        lines.append(f"             {reason}, so this service can't run in Portal.")
    elif provided(name):
        lines.append("             Portal runs this itself, outside its unit.")
    elif SYSTEM and unit and is_enabled(name) == "enabled" and name not in enabled_names():
        lines.append("             Enabled by its package. To start it with the desktop, run: "
                     f"sudo systemctl enable {name.removesuffix('.service')}")
    if messages := log_tail(name, 10):
        lines += ["", *messages]
    return "\n".join(lines)


def show_files(name):
    """`systemctl cat`: the unit file and its drop-ins."""
    unit = parse_unit(name)
    if unit is None:
        print(f"No files found for {name}.", file=sys.stderr)
        return 1
    print("\n\n".join(f"# {path}\n" + Path(path).read_text(errors="replace").rstrip()
                      for path in unit["__files__"]))
    return 0


# What changes a system service, and so needs root.
CHANGES = ("start", "stop", "restart", "try-restart", "reload", "reload-or-restart", "try-reload-or-restart", "kill",
           "enable", "disable", "reenable", "mask", "unmask", "reset-failed")
SYSTEM_VERBS = (*CHANGES, "is-active", "is-failed", "is-enabled", "status", "show", "cat", "list-units",
                "list-unit-files", "list-timers")


def user_main(args):
    """Run a command on the units in scope, the user's unless use_system_scope()."""
    quiet = False
    output = "short"
    legend = True
    everything = False
    now = False
    properties = []
    states = set()
    types = set()
    number = signal.SIGTERM
    main_only = False
    value_only = False
    rest = []
    i = 0
    while i < len(args):
        a = args[i]
        if a in ("-q", "--quiet"):
            quiet = True
        elif a == "--now":
            now = True
        elif a in ("--all", "-a"):
            everything = True
        elif a in ("--no-legend", "--legend=no", "--legend=false"):
            legend = False
        elif a.startswith("--output=") or (a.startswith("-o") and len(a) > 2):
            output = a.partition("=")[2] if a.startswith("--") else a[2:]
        elif a in ("--property", "-p", "-P", "--state"):
            if i + 1 == len(args):
                print(f"{a} requires an argument", file=sys.stderr)
                return 1
            i += 1
            if a == "--state":
                states.update(args[i].split(","))
            else:
                properties += args[i].split(",")
                value_only |= a == "-P"
        elif a.startswith(("--property=", "-p", "-P")):
            properties += (a.split("=", 1)[1] if "=" in a else a[2:]).split(",")
            value_only |= a.startswith("-P")
        elif a == "--failed":
            states.add("failed")
        elif a.startswith("--state="):
            states.update(a.split("=", 1)[1].split(","))
        elif a == "--value":
            value_only = True
        elif a.startswith(("--signal", "-s", "--type", "-t", "--kill-who")):
            if a in ("--signal", "-s", "--type", "-t", "--kill-whom", "--kill-who"):
                i += 1
                value = args[i] if i < len(args) else ""
            else:
                value = a.partition("=")[2] if a.startswith("--") else a[2:]
            if a.startswith("--kill-who"):
                main_only = value == "main"
            elif a.startswith(("--type", "-t")):
                types.update(value.split(","))
            else:
                number = signal_number(value, None)
                if number is None:
                    print(f"Failed to parse signal string {value}.", file=sys.stderr)
                    return 1
        elif a.startswith("-"):
            if a in ("--output", "-o") and i + 1 < len(args):
                output = args[i + 1]
            if a in ("--output", "-o", "--lines", "-n", "--job-mode", "--root", "--preset-mode", "--timestamp"):
                i += 1
        else:
            rest.append(a)
        i += 1
    if not rest:
        rest = ["list-units"]
    command, units = rest[0], [unit_name(u) for u in rest[1:]]
    if not command.startswith("list-"):
        # Patterns name the units that are loaded.
        loaded = sorted(PROVIDED | {p.name[:-6] for p in STATE.glob("*.state")})
        units = [match for u in units for match in (
            fnmatch.filter(loaded, u) if any(c in u for c in "*?[") else [main_name(u)])]
    if SYSTEM and command in CHANGES and os.geteuid() != 0:
        print(f"Only root can {command} system services. Run: sudo systemctl {shlex.join(args)}", file=sys.stderr)
        return 1
    if SYSTEM and command in ("enable", "disable", "reenable", "mask", "unmask"):
        return change_files(command, [unit_name(u) for u in rest[1:]], now)
    if command in ("start", "restart", "reload-or-restart", "try-restart", "reload", "try-reload-or-restart"):
        code = 0
        for u in units:
            if command.startswith("try") and status_of(u) != "active":
                continue
            if command == "reload" or ("reload" in command and can_reload(u)):
                code |= reload(u)
                continue
            if command != "start":
                stop(u)
            code |= start(u)
        return code
    if command == "stop":
        for u in units:
            if u in PLASMA_SESSION and in_plasma():
                return log_out()
            stop(u)
        return 0
    if command == "kill":
        for u in units:
            # The service's processes, not the supervisor: what their end
            # means is for Restart= to say.
            pid, main = read_pid(u), main_pid(u)
            # A daemon that left the group is still the main process.
            if pid and not main_only:
                send_signal({p for p in (*group_members(pid), main) if p and p != pid}, number)
            elif main:
                send_signal([main], number)
        return 0
    if command in ("enable", "disable", "reenable"):
        code = 0
        for u in units:
            if command in ("disable", "reenable"):
                code |= disable(u)
                if now and command == "disable":
                    stop(u)
            if command in ("enable", "reenable"):
                code |= enable(u)
                if now:
                    code |= start(u)
        return code
    if command in ("is-active", "is-failed", "is-enabled"):
        # Like systemctl: success when any named unit is in the asked state.
        any_good = False
        for u in units:
            if command == "is-enabled":
                state = is_enabled(u)
                any_good |= state in ("enabled", "static", "alias", "transient")
                state = state or "not-found"
            else:
                state = status_of(u)
                any_good |= state == ("active" if command == "is-active" else "failed")
            if not quiet:
                print(state)
        if any_good:
            return 0
        return 3 if command == "is-active" else 1
    if command == "status":
        if units:
            print("\n\n".join(status_text(u) for u in units))
        return 0 if all(status_of(u) == "active" for u in units) else 3
    if command == "cat":
        return max([show_files(u) for u in units], default=0)
    if command == "show":
        for u in units or ["portal-user-manager"]:
            for line in show(u, properties):
                print(line.split("=", 1)[1] if value_only else line)
        return 0
    if command in ("mask", "unmask"):
        code = 0
        for u in units:
            if command == "mask":
                code |= mask(u)
                if now:
                    stop(u)
            else:
                code |= unmask(u)
        return code
    if command in ("daemon-reload", "daemon-reexec", "reset-failed", "cancel", "preset", "revert"):
        if command == "reset-failed":
            for u in units:
                if status_of(u) == "failed":
                    set_status(u, "inactive")
        return 0
    if command in ("import-environment", "set-environment", "unset-environment", "show-environment"):
        env = load_env()
        if command == "import-environment":
            for k in rest[1:] or list(os.environ):
                if k in os.environ:
                    env[k] = os.environ[k]
        elif command == "set-environment":
            for pair in rest[1:]:
                if "=" in pair:
                    k, v = pair.split("=", 1)
                    env[k] = v
        elif command == "unset-environment":
            for k in rest[1:]:
                env.pop(k.split("=", 1)[0], None)
        else:
            for k, v in sorted(manager_env().items()):
                print(f"{k}={v}")
            return 0
        save_env(env)
        return 0
    if command == "list-timers":
        # Patterns may leave out the suffix, like unit names elsewhere.
        patterns = [u if u.endswith(".timer") else u.removesuffix(".service") + ".timer" for u in units]
        names = {p.name.rpartition(".")[0] for p in STATE.glob("*.timer.state")}
        list_timers([n for n in names if not patterns or any(fnmatch.fnmatchcase(n, p) for p in patterns)],
                    output, legend, everything)
        return 0
    if command in ("list-units", "list-unit-files", "list-sockets"):
        def listed(name):
            return ((not types or name.rpartition(".")[2] in types)
                    and (not units or any(fnmatch.fnmatchcase(name, pattern) for pattern in units)))

        if command == "list-unit-files":
            names = {p.name for directory in SEARCH if directory.is_dir() for p in directory.iterdir()
                     if p.name.rpartition(".")[2] in UNIT_TYPES}
            for name in sorted(names):
                if listed(name):
                    print(f"{name} {is_enabled(name) or 'static'}")
        elif command == "list-units":
            names = {unit for unit in PROVIDED if find_unit(unit) and not is_masked(unit)}
            if STATE.is_dir():
                names |= {p.name[:-6] for p in STATE.glob("*.state")}
            for name in sorted(names):
                state = status_of(name)
                sub = substate_of(name, state)
                if listed(name) and (not states or states & {"loaded", state, sub}):
                    print(f"{name} loaded {state}")
        return 0
    print(f"systemctl {'' if SYSTEM else '--user '}{command}: not available in Portal, which runs without systemd",
          file=sys.stderr)
    return 1


def log_out():
    return subprocess.call(["busctl", "--system", "call", "org.freedesktop.login1", "/org/freedesktop/login1",
                            "org.freedesktop.login1.Manager", "TerminateSession", "s", ""])


def forget_session():
    """End what an earlier session's supervisors still run, and their state.
    PIDs are reused, so only processes that are supervisors are touched."""
    for file in STATE.glob("*.pid"):
        try:
            pid = int(file.read_text())
            if Path("/proc", str(pid), "comm").read_text().strip() == SUPERVISOR:
                os.killpg(pid, signal.SIGKILL)
        except (OSError, ValueError):
            pass
    shutil.rmtree(STATE, ignore_errors=True)


def start_session():
    """Start the user's units with Plasma, which systemd would do at login."""
    save_env({**load_env(), **os.environ})
    session_start()
    # The shell notes which units it stands for before others may want them.
    deadline = time.monotonic() + 10
    while not (STATE / "shell").exists() and time.monotonic() < deadline:
        time.sleep(0.2)
    started = {"portal-session"}
    for target in ("default.target", "graphical-session-pre.target", "graphical-session.target"):
        start(target, started)
    # Plasma's own members of these run already. Only the user's are missing.
    for target in ("plasma-core", "plasma-workspace", "plasma-workspace-wayland"):
        folder = CONFIG / f"{target}.target.wants"
        for link in sorted(folder.iterdir()) if folder.is_dir() else ():
            if not is_masked(link.name):
                start(link.name, started)


def start_system():
    """Start the system services the user enabled, as a boot would."""
    forget_session()
    session_start()
    for name in enabled_names():
        if is_enabled(name) == "enabled":
            start(name)


def stop_system(seconds=5):
    """Let system services end in order before the session's processes go."""
    pids = [pid for pid in (read_pid(file.name[:-4]) for file in STATE.glob("*.pid")) if pid]
    send_signal(pids, signal.SIGTERM)
    deadline = time.monotonic() + seconds
    while any(map(alive, pids)) and time.monotonic() < deadline:
        time.sleep(0.05)


def system_main(args):
    # Portal has no system manager or delegated cgroups. The system bus
    # owns service activation and caches the service files. Reload that
    # cache, leaving Linux-only unit settings on disk for an actual boot.
    # Never redirect calls targeting another manager or an offline root.
    verb = [arg for arg in args if arg not in ("--system", "--quiet", "-q", "--no-pager")]
    if (verb == ["daemon-reload"] and os.geteuid() == 0
            and not Path("/run/systemd/system").is_dir()
            and Path("/run/dbus/system_bus_socket").is_socket()):
        if not any(flag in args for flag in ("--quiet", "-q")):
            print("Portal: reloading system bus services. Systemd units and cgroups are offline.",
                  file=sys.stderr)
        return os.execv("/usr/bin/busctl", ["busctl", "--system", "call", "org.freedesktop.DBus",
                                           "/org/freedesktop/DBus", "org.freedesktop.DBus", "ReloadConfig"])
    # The real client refuses to run without a booted systemd.
    if (Path("/run/systemd/system").is_dir() or any(arg in ("--global", "-h", "--help", "--version") for arg in args)
            or any(arg.startswith(("--root", "--image", "--host", "--machine", "-H", "-M")) for arg in args)):
        return os.execv(REAL, [REAL] + args)
    valued = ("-p", "-P", "--property", "-t", "--type", "--state", "-s", "--signal", "-o", "--output", "-n", "--lines")
    action = [arg for before, arg in zip([None, *args], args) if not arg.startswith("-") and before not in valued]
    # Portal's login1 service ends the desktop session, which is all there is
    # to turn off.
    power = {"poweroff": "PowerOff", "reboot": "Reboot", "halt": "Halt", "soft-reboot": "Reboot"}
    if action[:1] and action[0] in power:
        return os.execv("/usr/bin/busctl", [
            "busctl", "--system", "call", "org.freedesktop.login1", "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager", power[action[0]], "b", "false"])
    if not action or action[0] in SYSTEM_VERBS:
        use_system_scope()
        return sys.exit(user_main([arg for arg in args if arg != "--system"]))
    os.execv(REAL, [REAL] + args)


def main():
    args = sys.argv[1:]
    # Python ignores this one too, which no service expects to inherit.
    signal.signal(signal.SIGXFSZ, signal.SIG_DFL)
    if args[:1] == ["--system"] and args[1:2] and args[1].startswith("--portal-"):
        use_system_scope()
        args = args[1:]
    # Portal's own calls, from its session scripts and systemd-run.
    hooks = {"--portal-start": start_system if SYSTEM else start_session, "--portal-reset": forget_session,
             "--portal-stop": stop_system}
    if args and args[0] in hooks:
        sys.exit(hooks[args[0]]())
    if args[:1] == ["--portal-run-timer"]:
        sys.exit(run_timer(args[1:]))
    if "--user" in args:
        if Path("/run/systemd/system").is_dir() and (RUNTIME / "systemd/private").is_socket():
            os.execv(REAL, [REAL] + args)
        sys.exit(user_main([a for a in args if a != "--user"]))
    system_main(args)


if __name__ == "__main__":
    main()
