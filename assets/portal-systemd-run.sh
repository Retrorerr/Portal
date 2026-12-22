#!/bin/sh
# Portal systemd-run compatibility wrapper for systemd-free guest sessions.
# Delegates to /usr/bin/systemd-run whenever a live systemd manager is
# reachable; otherwise support a limited set of user launches.

user_mode=0
scope_mode=0
wait_mode=0

# First pass: determine whether the caller targeted --user or --system,
# whether it requested foreground execution (--scope/--wait), and handle
# help/version flags before mutating argv.
i=1
n=$#
while [ "$i" -le "$n" ]; do
    eval "arg=\${$i}"
    case "$arg" in
        --) break ;;
        --user) user_mode=1 ;;
        --scope) scope_mode=1 ;;
        --wait|-G|--pty|-t|--pipe|-P) wait_mode=1 ;;
        -h|--help|--version)
            if [ -x /usr/bin/systemd-run ]; then
                exec /usr/bin/systemd-run "$@"
            fi
            exit 0
            ;;
        -p|-E|--property|--setenv|--unit|-u|--description|--slice|--working-directory|--uid|--gid|--nice|--service-type|--machine|-M|--host|-H)
            i=$((i + 1))
            ;;
        --*=*) ;;
        -*) ;;
        *) break ;;
    esac
    i=$((i + 1))
done

if [ "$user_mode" -eq 1 ]; then
    if [ -S "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/systemd/private" ] && [ -x /usr/bin/systemd-run ]; then
        exec /usr/bin/systemd-run "$@"
    fi
elif [ -d /run/systemd/system ] && [ -x /usr/bin/systemd-run ]; then
    exec /usr/bin/systemd-run "$@"
fi

# No manager. Do not pretend to enforce properties, credentials or isolation.
# Unit names here are labels only, as used by desktop launchers.
option=""
stdin_null=0
stdout_null=0
stderr_null=0
while [ "$#" -gt 0 ]; do
    case "$1" in
        --) shift; break ;;
        --user|--scope|--quiet|-q|--collect|--wait|-G|--pipe|-P|--no-block|--no-ask-password|--same-dir|-d) shift ;;
        --unit=*|--description=*) shift ;;
        # A user scope already runs as a child of the caller. Slice names
        # are labels here and no group is torn down when one child exits.
        --slice=*)
            [ "$user_mode" -eq 1 ] || exit 2
            shift ;;
        --property=*)
            option="--property"
            value="${1#*=}"
            shift ;;
        --property|-p)
            [ "$#" -ge 2 ] || exit 2
            option="--property"
            value="$2"
            shift 2 ;;
        --unit|-u|--description)
            [ "$#" -ge 2 ] || exit 2
            shift 2 ;;
        --working-directory=*|--setenv=*)
            option="${1%%=*}"
            value="${1#*=}"
            shift ;;
        --working-directory|--setenv|-E)
            [ "$#" -ge 2 ] || exit 2
            option="$1"
            value="$2"
            shift 2 ;;
        -*) echo "Portal: option requires a systemd manager: $1" >&2; exit 2 ;;
        *) break ;;
    esac
    case "$option" in
        --property)
            [ "$user_mode" -eq 1 ] || exit 2
            case "$value" in
                OOMPolicy=continue|Type=exec|ExitType=cgroup) ;;
                # Ordering against the running session and unit metadata, which
                # app launchers (app2unit, uwsm) attach to every app. The session
                # is already up and ends its own programs, so nothing is lost.
                After=*|Before=*|PartOf=*|SourcePath=*|Description=*|Documentation=*|CollectMode=*|SyslogIdentifier=*) ;;
                StandardInput=null) stdin_null=1 ;;
                StandardOutput=null) stdout_null=1 ;;
                StandardError=null) stderr_null=1 ;;
                *) echo "Portal: option requires a systemd manager: --property=$value" >&2; exit 2 ;;
            esac ;;
        --working-directory) [ -n "$value" ] && CDPATH='' cd -- "$value" || exit 1 ;;
        --setenv|-E)
            case "${value%%=*}" in ''|[0-9]*|*[!a-zA-Z0-9_]*) exit 2 ;; esac
            export "$value" || exit 2 ;;
    esac
    option=""
done

[ "$#" -gt 0 ] || exit 2
if [ "$scope_mode" -eq 1 ] || [ "$wait_mode" -eq 1 ]; then
    [ "$stdin_null" -eq 1 ] && exec </dev/null
    [ "$stdout_null" -eq 1 ] && exec >/dev/null
    [ "$stderr_null" -eq 1 ] && exec 2>/dev/null
    exec "$@"
fi

# Popen waits for the child exec error pipe to close. A successful return
# means the executable started, not that a long-running job has completed.
python_bin=/usr/bin/python3
[ -x "$python_bin" ] || python_bin=$(command -v python3 2>/dev/null || echo /usr/bin/python3)
exec "$python_bin" -I -c '
import os, subprocess, sys
out_null = sys.argv[1] == "1"
err_null = sys.argv[2] == "1"
cmd = sys.argv[3:]
output = None
try:
    if not (out_null and err_null):
        directory = os.environ.get("XDG_RUNTIME_DIR") or "/tmp"
        log = os.path.join(directory, "portal-systemd-run.log")
        fd = os.open(log, os.O_APPEND | os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        output = os.fdopen(fd, "ab")
        if os.fstat(fd).st_size > 1048576:
            output.truncate(0)
    stdout = subprocess.DEVNULL if out_null else output
    stderr = subprocess.DEVNULL if err_null else (output if out_null else subprocess.STDOUT)
    subprocess.Popen(cmd, start_new_session=True, stdin=subprocess.DEVNULL,
                     stdout=stdout, stderr=stderr)
except OSError as error:
    print("Portal: launch failed:", error, file=sys.stderr)
    sys.exit(127 if isinstance(error, FileNotFoundError) else 126)
finally:
    if output is not None:
        output.close()
' "$stdout_null" "$stderr_null" "$@"
