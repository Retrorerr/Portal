#!/usr/bin/python3 -I
"""`systemctl --user` for desktops running without a systemd user manager.

Android gives an app neither a PID 1 nor a delegated cgroup, so `systemd
--user` cannot start inside Portal. Omarchy, like other systemd desktops,
starts its session services as user units (the wallpaper daemon, crash watch,
notifications, input method) and manages them with `systemctl --user`. This
runner reads the same unit files from the standard user unit paths and runs
their services, so those units work unchanged. System-scope calls go to the
real systemctl except for reloading Portal's system service definitions.

Supported: start, stop, restart, try-restart, reload, reload-or-restart, kill,
enable, disable (with --now), is-active, is-enabled, is-failed, status, show,
reset-failed, daemon-reload, cancel, import-environment, set-environment,
unset-environment, show-environment, list-units, list-unit-files,
list-timers. Targets start the services they want; timers and sockets are
reported inactive. Starting xdg-desktop-autostart.target runs the session's
XDG autostart entries, as systemd's xdg-autostart-generator units would.
"""
import fnmatch
import glob
import os
import re
import select
import shlex
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

REAL = "/usr/bin/systemctl"
HOME = Path(os.environ.get("HOME") or os.path.expanduser("~"))
RUNTIME = Path(os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}")
STATE = RUNTIME / "portal-systemd"
CONFIG = Path(os.environ.get("XDG_CONFIG_HOME") or HOME / ".config") / "systemd/user"
DATA = Path(os.environ.get("XDG_DATA_HOME") or HOME / ".local/share") / "systemd/user"
# systemd.unit(5)'s user unit load path, highest priority first.
SEARCH = [CONFIG, Path("/etc/systemd/user"), RUNTIME / "systemd/user", DATA,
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
UNIT_TYPES = ("service", "socket", "target", "timer", "path", "slice", "scope",
              "mount", "automount", "swap", "device")
# foo@bar.service: prefix with "@", instance (which may hold dots), suffix.
INSTANCE = re.compile(r"^([^@]+@)(.+)(\.[a-z]+)$")
EXIT_EXEC = 203
# Deaths by these signals count as a clean exit, see systemd.service(5).
CLEAN_SIGNALS = [getattr(signal, name) for name in ("SIGHUP", "SIGINT", "SIGTERM", "SIGPIPE")
                 if hasattr(signal, name)]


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
    return sections


def specifiers(value, name):
    m = INSTANCE.match(name)
    instance = m.group(2) if m else ""
    stem = name.rpartition(".")[0] or name

    def xdg(variable, fallback):
        return os.environ.get(variable) or str(HOME / fallback)

    table = {
        "h": str(HOME), "t": str(RUNTIME), "u": os.environ.get("USER", ""),
        "U": str(os.getuid()), "n": name, "N": stem,
        "p": stem.split("@")[0], "i": instance,
        "I": re.sub(r"\\x([0-9a-fA-F]{2})", lambda m: chr(int(m.group(1), 16)), instance.replace("-", "/")),
        "S": xdg("XDG_STATE_HOME", ".local/state"), "C": xdg("XDG_CACHE_HOME", ".cache"),
        "E": xdg("XDG_CONFIG_HOME", ".config"), "T": "/tmp", "V": "/var/tmp",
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
    env = dict(os.environ)
    env.update(load_env())
    return env


def state_path(name, kind):
    return STATE / f"{name}.{kind}"


def read_pid(name):
    try:
        pid = int(state_path(name, "pid").read_text())
        os.kill(pid, 0)
        return pid
    except (OSError, ValueError):
        return None


def bus_pid(name):
    """The process that owns a service's BusName=. The session bus starts most
    of these itself, where systemd would have it start the unit."""
    if not name.endswith(".service") or name in PROVIDED:
        return None
    names = (parse_unit(name) or {}).get("Service", {}).get("BusName")
    if not names:
        return None
    try:
        reply = subprocess.run(
            ["dbus-send", "--session", "--print-reply=literal", "--reply-timeout=2000",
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
        return None


def status_of(name):
    if name in PROVIDED:
        return "active"
    if read_pid(name) or bus_pid(name):
        return "active"
    try:
        state = state_path(name, "state").read_text().strip() or "inactive"
    except OSError:
        return "inactive"
    if state == "active" and state_path(name, "pid").exists():
        return "failed"
    return state


def substate_of(name, active):
    if active == "active":
        if name.endswith(".target"):
            return "active"
        return "running" if name in PROVIDED or read_pid(name) or bus_pid(name) else "exited"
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
        factor = units.get(match.group(2).lower())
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


def command_lines(unit, key, name, env=None):
    env = os.environ if env is None else env
    out = []
    for raw in unit.get("Service", {}).get(key, []):
        raw = specifiers(raw, name)
        ignore = renamed = False
        expand = True
        while raw and raw[0] in "-@:+!":
            ignore = ignore or raw[0] == "-"
            renamed = renamed or raw[0] == "@"
            expand = expand and raw[0] != ":"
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
                out.append((argv, ignore))
    return out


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


def run_all(lines, env, cwd, **streams):
    """Run commands in turn. One that can't start fails like any other."""
    for argv, ignore in lines:
        try:
            code = subprocess.call(argv, env=env, cwd=cwd, **streams)
        except OSError as error:
            print(f"{argv[0]}: {error.strerror}", file=sys.stderr)
            code = EXIT_EXEC
        if code and not ignore:
            return code
    return 0


def last(service, key, default):
    return (service.get(key) or [default])[-1]


def working_directory(service, name):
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
            fields = Path("/proc", entry, "stat").read_text(errors="replace").rpartition(")")[2].split()
        except OSError:
            continue
        if len(fields) > 2 and fields[0] not in "ZX" and int(fields[2]) == group:
            members.append(int(entry))
    return members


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

    def wait_until(self, done, timeout=None, poll=None):
        """Sleep until `done()`, waking for signals and every `poll` seconds."""
        deadline = None if timeout is None else time.monotonic() + timeout
        while not done():
            left = None if deadline is None else deadline - time.monotonic()
            if left is not None and left <= 0:
                return False
            waits = [t for t in (left, poll) if t is not None]
            select.select([self.wake], [], [], min(waits) if waits else None)
            try:
                os.read(self.wake, 512)
            except BlockingIOError:
                pass
        return True

    def spawn(self, argv, env, cwd, **streams):
        try:
            return subprocess.Popen(argv, env=env, cwd=cwd, **streams)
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
            return sorted({*main(), *(group_members(os.getpid()) if self.own_group else [])})

        targets = everything if mode == "control-group" else main
        send_signal(targets(), signal_number(last(service, "KillSignal", "SIGTERM")))
        # Only a child's death wakes the wait; its descendants are polled for.
        if not self.wait_until(lambda: not targets(), stop_timeout(service), poll=0.05):
            send_signal(targets(), signal.SIGKILL)
        if mode == "mixed":
            send_signal(everything(), signal.SIGKILL)
        if self.child:
            self.wait_until(lambda: self.child.poll() is not None, 2)

    def finish(self, status):
        set_status(self.name, status)
        for kind in ("main", "pid"):
            path = state_path(self.name, kind)
            try:
                if kind == "main" or path.read_text().strip() == str(os.getpid()):
                    path.unlink()
            except OSError:
                pass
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
        delay = parse_timespan(last(service, "RestartSec", "0.1"), default=0.1)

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
                    env["MAINPID"] = str(self.child.pid)
                    state_path(name, "main").write_text(env["MAINPID"])
                    set_status(name, "active")
                    code = self.run(lines("ExecStartPost"), env, cwd)
                    if not code:
                        self.wait_until(lambda: self.stopping or self.child.poll() is not None)
                        code = self.child.poll() or 0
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
    """Body of the per-service supervisor process."""
    STATE.mkdir(parents=True, exist_ok=True)
    supervisor = Supervisor(name, own_group)
    try:
        return supervisor.serve()
    finally:
        supervisor.close()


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
    if name in PROVIDED:
        return 0
    if name == AUTOSTART_TARGET:
        run_autostart()
    if name.endswith(".target"):
        set_status(name, "active")
        for member in target_members(name):
            if not is_masked(member):
                start(member, started)
        return 0
    if not name.endswith(".service"):
        return 0
    if is_masked(name):
        print(f"Failed to start {name}: Unit {name} is masked.", file=sys.stderr)
        return 1
    unit = parse_unit(name)
    if unit is None:
        print(f"Failed to start {name}: Unit {name} not found.", file=sys.stderr)
        return 5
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
        return 0
    if kind == "oneshot":
        senv = service_env(unit, name, env)
        if senv is None:
            print(f"Failed to start {name}: a required EnvironmentFile is missing.", file=sys.stderr)
            set_status(name, "failed")
            return 1
        cwd = working_directory(service, name)
        options = exec_options(service)
        if run_all(command_lines(unit, "ExecCondition", name, senv), senv, cwd, **options):
            set_status(name, "inactive")
            return 0
        code = run_all([line for key in ("ExecStartPre", "ExecStart", "ExecStartPost")
                        for line in command_lines(unit, key, name, senv)], senv, cwd, **options)
        failed = not clean_exit(service, code)
        remain = truthy(last(service, "RemainAfterExit", "no"))
        set_status(name, "failed" if failed else ("active" if remain else "inactive"))
        return 1 if failed else 0
    STATE.mkdir(parents=True, exist_ok=True)
    log_path = STATE / f"{name}.log"
    # No journal rotates it, so a restart starts a large one over.
    mode = "wb" if log_path.exists() and log_path.stat().st_size > LOG_LIMIT else "ab"
    with open(log_path, mode, buffering=0) as log:
        proc = subprocess.Popen([sys.executable, "-I", os.path.abspath(__file__), "--portal-supervise", name],
                                stdin=subprocess.PIPE, stdout=log, stderr=log, start_new_session=True)
    # The supervisor waits for the end of its input, so even one that ends at
    # once finds, and removes, its own pid file.
    state_path(name, "pid").write_text(str(proc.pid))
    proc.stdin.close()
    return 0


def stop(name):
    if name in PROVIDED:
        return 0
    if name.endswith(".target"):
        for member in target_members(name):
            stop(member)
        set_status(name, "inactive")
        return 0
    pid = read_pid(name)
    unit = parse_unit(name) or {}
    service = unit.get("Service", {})
    if pid:
        send_signal([pid], signal.SIGTERM)
        # ExecStop, the kill and ExecStopPost may each take the timeout.
        deadline = time.monotonic() + 3 * stop_timeout(service) + 3
        while read_pid(name) and time.monotonic() < deadline:
            time.sleep(0.02)
        if read_pid(name):
            try:
                os.killpg(pid, signal.SIGKILL)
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
                    **exec_options(service))
    for kind in ("pid", "main"):
        try:
            state_path(name, kind).unlink()
        except OSError:
            pass
    if status_of(name) == "active":
        set_status(name, "inactive")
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
    return 1 if run_all(lines, env, working_directory(unit["Service"], name), **exec_options(unit["Service"])) else 0


def is_enabled(name):
    if is_masked(name):
        return "masked"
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
        "Job": "", "Type": (unit or {}).get("Service", {}).get("Type", ["simple"])[-1],
    }
    keys = properties or list(values)
    return [f"{k}={values.get(k, '')}" for k in keys]


def user_main(args):
    quiet = False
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
            fnmatch.filter(loaded, u) if any(c in u for c in "*?[") else [u])]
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
            stop(u)
        return 0
    if command == "kill":
        for u in units:
            # The service's processes, not the supervisor: what their end
            # means is for Restart= to say.
            pid, main = read_pid(u), main_pid(u)
            if pid and not main_only:
                send_signal([p for p in group_members(pid) if p != pid], number)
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
                any_good |= state in ("enabled", "static", "alias")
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
        for u in units:
            print(f"● {u}\n     Active: {status_of(u)}  (Portal user unit runner)")
        return 0 if all(status_of(u) == "active" for u in units) else 3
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
    if command in ("list-units", "list-unit-files", "list-timers", "list-sockets"):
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
    print(f"systemctl --user {command}: not available without a systemd user manager", file=sys.stderr)
    return 1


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
    # The real client refuses to run without a booted systemd. Portal's login1
    # service ends the desktop session, which is all there is to turn off.
    power = {"poweroff": "PowerOff", "reboot": "Reboot", "halt": "Halt", "soft-reboot": "Reboot"}
    action = [arg for arg in args if not arg.startswith("-")]
    if (action[:1] and action[0] in power and not Path("/run/systemd/system").is_dir()
            and not any(arg.startswith(("--root", "--host", "--machine", "-H", "-M")) for arg in args)):
        return os.execv("/usr/bin/busctl", [
            "busctl", "--system", "call", "org.freedesktop.login1", "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager", power[action[0]], "b", "false"])
    os.execv(REAL, [REAL] + args)


def main():
    args = sys.argv[1:]
    # Python ignores this one too, which no service expects to inherit.
    signal.signal(signal.SIGXFSZ, signal.SIG_DFL)
    if args[:1] == ["--portal-supervise"]:
        # Input ends once the pid file is written.
        sys.stdin.buffer.read()
        os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
        sys.exit(supervise(args[1], own_group=os.getpgrp() == os.getpid()))
    if "--user" in args:
        sys.exit(user_main([a for a in args if a != "--user"]))
    system_main(args)


if __name__ == "__main__":
    main()
