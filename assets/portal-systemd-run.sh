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
while [ "$#" -gt 0 ]; do
    case "$1" in
        --) shift; break ;;
        --user|--scope|--quiet|-q|--collect|--wait|-G|--pipe|-P|--no-block|--no-ask-password|--same-dir|-d) shift ;;
        --unit=*|--description=*) shift ;;
        # A user scope already runs as a child of the caller. Slice names
        # are labels here and no group is torn down when one child exits.
        --slice=*|--property=OOMPolicy=continue|--property=Type=exec|--property=ExitType=cgroup)
            [ "$user_mode" -eq 1 ] || exit 2
            shift ;;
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
        --working-directory) [ -n "$value" ] && CDPATH='' cd -- "$value" || exit 1 ;;
        --setenv|-E)
            case "${value%%=*}" in ''|[0-9]*|*[!a-zA-Z0-9_]*) exit 2 ;; esac
            export "$value" || exit 2 ;;
    esac
    option=""
done

[ "$#" -gt 0 ] || exit 2
if [ "$scope_mode" -eq 1 ] || [ "$wait_mode" -eq 1 ]; then
    exec "$@"
fi

# Popen waits for the child exec error pipe to close. A successful return
# means the executable started, not that a long-running job has completed.
exec /usr/bin/python3 -I -c '
import os, subprocess, sys
try:
    directory = os.environ.get("XDG_RUNTIME_DIR") or "/tmp"
    log = os.path.join(directory, "portal-systemd-run.log")
    fd = os.open(log, os.O_APPEND | os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "ab") as output:
        if os.fstat(fd).st_size > 1048576:
            output.truncate(0)
        subprocess.Popen(sys.argv[1:], start_new_session=True, stdin=subprocess.DEVNULL,
                         stdout=output, stderr=subprocess.STDOUT)
except OSError as error:
    print("Portal: launch failed:", error, file=sys.stderr)
    sys.exit(127 if isinstance(error, FileNotFoundError) else 126)
' "$@"
