#!/usr/bin/python3 -I
"""`systemctl --user` for desktops running without a systemd user manager.

Android gives an app neither a PID 1 nor a delegated cgroup, so `systemd
--user` cannot start inside Portal. Omarchy, like other systemd desktops,
starts its session services as user units (the wallpaper daemon, crash watch,
notifications, input method) and manages them with `systemctl --user`. This
runner reads the same unit files from the standard user unit paths and runs
their services, so those units work unchanged. System-scope calls go to the
real systemctl except for reloading Portal's system service definitions.

Supported: start, stop, restart, try-restart, reload-or-restart, kill,
enable, disable (with --now), is-active, is-enabled, is-failed, status, show,
reset-failed, daemon-reload, cancel, import-environment, set-environment,
unset-environment, show-environment, list-units, list-unit-files,
list-timers. Targets start the services they want; timers and sockets are
reported inactive. Starting xdg-desktop-autostart.target runs the session's
XDG autostart entries, as systemd's xdg-autostart-generator units would.
"""
import os
import re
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
SEARCH = [CONFIG, Path("/etc/systemd/user"), Path("/usr/local/lib/systemd/user"), Path("/usr/lib/systemd/user")]
ENV_FILE = STATE / "environment"


def unit_name(name):
    return name if "." in name else name + ".service"


def is_mask_link(path):
    try:
        return path.is_symlink() and os.path.realpath(path) == "/dev/null"
    except OSError:
        return False


def find_unit(name):
    base = name
    template = None
    m = re.match(r"^(.+@)([^.]*)(\.[a-z]+)$", name)
    if m and m.group(2):
        template = m.group(1) + m.group(3)
    for directory in SEARCH:
        for candidate in (base, template):
            if not candidate:
                continue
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
    files = [path]
    stem = name
    m = re.match(r"^(.+@)[^.]*(\.[a-z]+)$", name)
    names = [stem] + ([m.group(1) + m.group(2)] if m else [])
    for directory in reversed(SEARCH):
        for n in names:
            d = directory / (n + ".d")
            if d.is_dir():
                files += sorted(d.glob("*.conf"))
    sections = {}
    for file in files:
        section = None
        try:
            lines = file.read_text(errors="replace").splitlines()
        except OSError:
            continue
        joined = []
        for line in lines:
            if joined and joined[-1].endswith("\\"):
                joined[-1] = joined[-1][:-1] + " " + line.strip()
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
    instance = ""
    m = re.match(r"^.+@([^.]*)\.[a-z]+$", name)
    if m:
        instance = m.group(1)
    table = {
        "h": str(HOME), "t": str(RUNTIME), "u": os.environ.get("USER", ""),
        "U": str(os.getuid()), "n": name, "N": name.rsplit(".", 1)[0],
        "p": name.split("@")[0].rsplit(".", 1)[0], "i": instance, "I": instance,
        "S": str(HOME / ".local/state"), "C": str(HOME / ".cache"),
        "E": str(HOME / ".config"), "%": "%",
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
    tmp.write_text("".join(f"{k}={v}\n" for k, v in sorted(env.items())))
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


def status_of(name):
    if read_pid(name):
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
        return "running" if read_pid(name) else "exited"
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


def conditions_hold(unit, name, env):
    for key, values in unit.get("Unit", {}).items():
        for raw in values:
            value = specifiers(raw, name)
            negate = value.startswith("!")
            value = value[1:] if negate else value
            if key == "ConditionEnvironment":
                k, _, v = value.partition("=")
                result = (k in env and (not _ or env[k] == v))
            elif key == "ConditionPathExists":
                result = os.path.exists(value)
            elif key == "ConditionPathIsDirectory":
                result = os.path.isdir(value)
            elif key == "ConditionFileIsExecutable":
                result = os.access(value, os.X_OK)
            elif key == "ConditionFileNotEmpty":
                result = os.path.isfile(value) and os.path.getsize(value) > 0
            elif key == "ConditionMemory":
                result = memory_condition_holds(value)
            else:
                continue
            if result == negate:
                return False
    return True


def command_lines(unit, key, name):
    out = []
    for raw in unit.get("Service", {}).get(key, []):
        raw = specifiers(raw, name)
        ignore = False
        while raw and raw[0] in "-@:+!":
            ignore = ignore or raw[0] == "-"
            raw = raw[1:]
        try:
            argv = shlex.split(raw)
        except ValueError:
            continue
        if argv:
            out.append((argv, ignore))
    return out


def service_env(unit, name, env):
    env = dict(env)
    service = unit.get("Service", {})
    for file in service.get("EnvironmentFile", []):
        file = specifiers(file, name)
        optional = file.startswith("-")
        try:
            for line in Path(file.lstrip("-")).read_text().splitlines():
                line = line.strip()
                if line and not line.startswith("#") and "=" in line:
                    k, v = line.split("=", 1)
                    env[k.strip()] = v.strip().strip('"')
        except OSError:
            if not optional:
                return None
    for item in service.get("Environment", []):
        for pair in shlex.split(specifiers(item, name)):
            if "=" in pair:
                k, v = pair.split("=", 1)
                env[k] = v
    # This process is the manager that directly spawns the unit's commands.
    # Services can verify their parent against MANAGERPID.
    env["MANAGERPID"] = str(os.getpid())
    return env


def run_all(lines, env, cwd):
    for argv, ignore in lines:
        code = subprocess.call(argv, env=env, cwd=cwd)
        if code and not ignore:
            return code
    return 0


def supervise(name):
    """Body of the per-service supervisor process."""
    unit = parse_unit(name)
    if unit is None:
        return 1
    env = service_env(unit, name, manager_env())
    service = unit.get("Service", {})
    cwd = specifiers(service.get("WorkingDirectory", ["~"])[-1], name).lstrip("-")
    cwd = str(HOME) if cwd == "~" else cwd
    if not os.path.isdir(cwd):
        cwd = str(HOME)
    restart = service.get("Restart", ["no"])[-1]
    delay = parse_timespan(service.get("RestartSec", ["0.1"])[-1], default=0.1)
    stdout_target = subprocess.DEVNULL if service.get("StandardOutput", [""])[-1] == "null" else None
    stderr_target = subprocess.DEVNULL if service.get("StandardError", [""])[-1] == "null" else None
    stdin_target = subprocess.DEVNULL if service.get("StandardInput", [""])[-1] == "null" else None

    def clear_own_pid():
        p = state_path(name, "pid")
        try:
            if p.read_text().strip() == str(os.getpid()):
                p.unlink()
        except OSError:
            pass

    if command_lines(unit, "ExecCondition", name) and run_all(command_lines(unit, "ExecCondition", name), env, cwd):
        set_status(name, "inactive")
        clear_own_pid()
        return 0
    if run_all(command_lines(unit, "ExecStartPre", name), env, cwd):
        set_status(name, "failed")
        clear_own_pid()
        return 1
    starts = command_lines(unit, "ExecStart", name)
    if not starts:
        set_status(name, "failed")
        clear_own_pid()
        return 1
    child = None

    def stop(*_):
        if child and child.poll() is None:
            child.terminate()
            try:
                child.wait(5)
            except subprocess.TimeoutExpired:
                child.kill()
        for argv, _ignore in command_lines(unit, "ExecStop", name):
            subprocess.call(argv, env=env, cwd=cwd)
        set_status(name, "inactive")
        clear_own_pid()
        os._exit(0)

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    failures = 0
    while True:
        set_status(name, "active")
        started = time.monotonic()
        argv, ignore = starts[-1]
        try:
            child = subprocess.Popen(argv, env=env, cwd=cwd, stdin=stdin_target,
                                     stdout=stdout_target, stderr=stderr_target)
        except OSError:
            child = None
            code = 203
        else:
            post_code = run_all(command_lines(unit, "ExecStartPost", name), env, cwd)
            if post_code:
                if child.poll() is None:
                    child.terminate()
                    try:
                        child.wait(5)
                    except subprocess.TimeoutExpired:
                        child.kill()
                code = post_code
            else:
                code = child.wait()
        ok = code == 0 or ignore
        if restart == "always" or (restart in ("on-failure", "on-abnormal") and not ok):
            failures = failures + 1 if time.monotonic() - started < 10 else 0
            if failures > 5:
                set_status(name, "failed")
                clear_own_pid()
                return 1
            time.sleep(delay)
            continue
        set_status(name, "inactive" if ok else "failed")
        clear_own_pid()
        return 0 if ok else 1


def wanted_by_targets(name):
    unit = parse_unit(name)
    if not unit:
        return []
    return [t for v in unit.get("Install", {}).get("WantedBy", []) + unit.get("Install", {}).get("RequiredBy", []) for t in v.split()]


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


AUTOSTART_TARGET = "xdg-desktop-autostart.target"
FIELD_CODE = re.compile(r"^%[fFuUdDnNickvm]$")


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
    truthy = ("true", "1", "yes")
    if entry.get("Type", "Application") != "Application" or entry.get("Hidden", "").lower() in truthy:
        return None
    if entry.get("X-systemd-skip", "").lower() in truthy:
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
    argv = [a.replace("%%", "%") for a in argv if not FIELD_CODE.match(a)]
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
                argv = autostart_argv(desktop_entry(path), env)
            except OSError as error:
                log.write(f"failed {path}: {error}\n".encode())
                continue
            if argv is None:
                continue
            log.write(f"start {path}\n".encode())
            try:
                subprocess.Popen(argv, env=env, cwd=str(HOME), stdin=subprocess.DEVNULL,
                                 stdout=log, stderr=log, start_new_session=True)
            except OSError as error:
                log.write(f"failed {path}: {error}\n".encode())


def start(name, started=None):
    started = started if started is not None else set()
    if name in started:
        return 0
    started.add(name)
    if name == AUTOSTART_TARGET:
        run_autostart()
    if name.endswith(".target"):
        set_status(name, "active")
        code = 0
        for member in target_members(name):
            code |= start(member, started)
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
    for key in ("Requires", "Wants"):
        for v in unit.get("Unit", {}).get(key, []):
            for dep in v.split():
                if dep.endswith(".service"):
                    start(dep, started)
    if read_pid(name):
        return 0
    env = manager_env()
    if not conditions_hold(unit, name, env):
        set_status(name, "inactive")
        return 0
    service = unit.get("Service", {})
    kind = service.get("Type", ["simple"])[-1]
    if kind == "oneshot":
        senv = service_env(unit, name, env)
        if senv is None:
            set_status(name, "failed")
            return 1
        code = run_all(command_lines(unit, "ExecStartPre", name) + command_lines(unit, "ExecStart", name)
                       + command_lines(unit, "ExecStartPost", name), senv, str(HOME))
        remain = service.get("RemainAfterExit", ["no"])[-1] in ("yes", "true", "1")
        set_status(name, "failed" if code else ("active" if remain else "inactive"))
        return 1 if code else 0
    STATE.mkdir(parents=True, exist_ok=True)
    log = open(STATE / f"{name}.log", "ab", buffering=0)
    proc = subprocess.Popen([sys.executable, os.path.abspath(__file__), "--portal-supervise", name],
                            stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
    state_path(name, "pid").write_text(str(proc.pid))
    return 0


def stop(name):
    if name.endswith(".target"):
        for member in target_members(name):
            stop(member)
        set_status(name, "inactive")
        return 0
    pid = read_pid(name)
    if pid:
        try:
            os.kill(pid, signal.SIGTERM)
        except OSError:
            pass
        for _ in range(60):
            if not read_pid(name):
                break
            time.sleep(0.1)
        else:
            try:
                os.killpg(pid, signal.SIGKILL)
            except OSError:
                pass
    try:
        state_path(name, "pid").unlink()
    except OSError:
        pass
    if status_of(name) == "active":
        set_status(name, "inactive")
    return 0


def is_enabled(name):
    if is_masked(name):
        return "masked"
    for target in wanted_by_targets(name):
        if (CONFIG / f"{target}.wants" / name).exists():
            return "enabled"
    for directory in SEARCH[1:]:
        for target in wanted_by_targets(name):
            if (directory / f"{target}.wants" / name).exists():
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
    for target in wanted_by_targets(name):
        d = CONFIG / f"{target}.wants"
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
    for target in wanted_by_targets(name):
        link = CONFIG / f"{target}.wants" / name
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
        "UnitFileState": is_enabled(name) or "", "MainPID": str(read_pid(name) or 0),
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
        elif a.startswith("-"):
            if a in ("--kill-whom", "--signal", "-s", "--output", "--type", "-t") and "=" not in a:
                i += 1
        else:
            rest.append(a)
        i += 1
    if not rest:
        rest = ["list-units"]
    command, units = rest[0], [unit_name(u) for u in rest[1:]]
    if command in ("start", "restart", "reload-or-restart", "try-restart", "reload", "try-reload-or-restart"):
        code = 0
        for u in units:
            if command.startswith("try") and status_of(u) != "active":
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
            pid = read_pid(u)
            if pid:
                os.killpg(pid, signal.SIGTERM)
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
        return 1 if command == "is-enabled" else 3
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
        if command == "list-unit-files":
            for directory in SEARCH:
                if directory.is_dir():
                    for p in sorted(directory.glob("*.service")):
                        print(f"{p.name} {is_enabled(p.name) or 'static'}")
        elif command == "list-units":
            if STATE.is_dir():
                for p in sorted(STATE.glob("*.state")):
                    name = p.name[:-6]
                    state = status_of(name)
                    sub = substate_of(name, state)
                    if not states or "loaded" in states or state in states or sub in states:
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
    if args[:1] == ["--portal-supervise"]:
        sys.exit(supervise(args[1]))
    if "--user" in args:
        sys.exit(user_main([a for a in args if a != "--user"]))
    system_main(args)


if __name__ == "__main__":
    main()
