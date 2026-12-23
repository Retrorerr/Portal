#!/bin/sh
# Portal systemd-run compatibility wrapper for systemd-free guest sessions.
# Delegates to /usr/bin/systemd-run whenever a live systemd manager is
# reachable; otherwise support a limited set of user launches. Timers go to
# the `systemctl` stand-in, which keeps them.

user_mode=0
scope_mode=0
wait_mode=0
timer_mode=0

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
        --wait|--pty|--pty-late|--pipe|--shell) wait_mode=1 ;;
        --on-*=*|--timer-property=*|--on-clock-change|--on-timezone-change) timer_mode=1 ;;
        --on-*|--timer-property) timer_mode=1; i=$((i + 1)) ;;
        -h|--help|--version)
            if [ -x /usr/bin/systemd-run ]; then
                exec /usr/bin/systemd-run "$@"
            fi
            exit 0
            ;;
        --property|--setenv|--unit|--description|--slice|--working-directory|--uid|--gid|--nice|--service-type|--machine|--host|--background)
            i=$((i + 1))
            ;;
        --*) ;;
        -*)
            # Short options may be joined (-qdP), the last with its value (-pA=B).
            rest=${arg#-}
            while [ -n "$rest" ]; do
                flag=${rest%"${rest#?}"}
                rest=${rest#?}
                case "$flag" in
                    [PtS]) wait_mode=1 ;;
                    [pEuMHC])
                        [ -n "$rest" ] || i=$((i + 1))
                        rest='' ;;
                esac
            done ;;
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

if [ "$timer_mode" -eq 1 ]; then
    scope=--system
    [ "$user_mode" -eq 0 ] || scope=''
    exec /usr/bin/python3 -I /usr/local/lib/portal/portal-systemctl $scope --portal-run-timer "$@"
fi

# No manager. Do not pretend to enforce properties, credentials or isolation.
# Unit names here are labels only, as used by desktop launchers.
# A systemd time span ("90", "30s", "1min 30s") in seconds. Under one second is
# rounded up, so that it stays a limit.
seconds() {
    printf '%s\n' "$1" | awk '
        BEGIN {
            split("ms:0.001 msec:0.001 s:1 sec:1 second:1 seconds:1 m:60 min:60 minute:60 minutes:60 " \
                  "h:3600 hr:3600 hour:3600 hours:3600 d:86400 day:86400 days:86400", list, " ")
            for (i in list) { split(list[i], pair, ":"); unit[pair[1]] = pair[2] }
        }
        {
            text = $0
            while (match(text, /^ *[0-9]+ *[a-z]*/)) {
                part = substr(text, 1, RLENGTH)
                text = substr(text, RLENGTH + 1)
                name = part; gsub(/[0-9 ]/, "", name)
                if (name == "") name = "s"
                if (!(name in unit)) exit 1
                total += part * unit[name]
                found = 1
            }
            if (!found || text !~ /^ *$/ || total == 0) exit 1
            print int(total) + (total > int(total))
            ok = 1
        }
        END { exit !ok }'
}

option=""
nice=""
max_time=""
shell_mode=0
stdin_null=0
stdout_null=0
stderr_null=0
while [ "$#" -gt 0 ]; do
    case "$1" in
        --) shift; break ;;
        --user|--scope|--quiet|--collect|--wait|--pipe|--pty|--pty-late|--no-block|--no-ask-password|--same-dir) shift ;;
        --slice-inherit|--send-sighup|--ignore-failure|--remain-after-exit) shift ;;
        --shell) shell_mode=1; shift ;;
        --unit=*|--description=*|--background=*|--expand-environment=*) shift ;;
        # A user scope already runs as a child of the caller. Slice names
        # are labels here and no group is torn down when one child exits.
        --slice=*)
            [ "$user_mode" -eq 1 ] || exit 2
            shift ;;
        --slice)
            [ "$user_mode" -eq 1 ] && [ "$#" -ge 2 ] || exit 2
            shift 2 ;;
        --unit|--description|--background)
            [ "$#" -ge 2 ] || exit 2
            shift 2 ;;
        --property=*|--working-directory=*|--setenv=*|--nice=*|--service-type=*)
            option="${1%%=*}"
            value="${1#*=}"
            shift ;;
        --property|--working-directory|--setenv|--nice|--service-type)
            [ "$#" -ge 2 ] || exit 2
            option="$1"
            value="$2"
            shift 2 ;;
        -[qdGPtSr]) [ "$1" = -S ] && shell_mode=1; shift ;;
        -[pEu])
            [ "$#" -ge 2 ] || exit 2
            option="$1"
            value="$2"
            shift 2 ;;
        -[pEu]?*)
            value="${1#??}"
            option="${1%"$value"}"
            shift ;;
        -[qdGPtSr]?*)
            # Split the first of several joined flags off.
            arg=$1
            shift
            rest="${arg#??}"
            set -- "${arg%"$rest"}" "-$rest" "$@" ;;
        -*) echo "Portal: option requires a systemd manager: $1" >&2; exit 2 ;;
        *) break ;;
    esac
    case "$option" in
        --service-type) option=--property; value="Type=$value" ;;
        --nice) option=--property; value="Nice=$value" ;;
    esac
    case "$option" in
        --property|-p)
            [ "$user_mode" -eq 1 ] || exit 2
            case "$value" in
                OOMPolicy=*|Type=exec|Type=simple|Type=oneshot|ExitType=*|KillMode=*|SendSIGHUP=*|TimeoutStopSec=*|RemainAfterExit=*|Slice=*) ;;
                # Ordering against the running session and unit metadata, which
                # app launchers (app2unit, uwsm) attach to every app. The session
                # is already up and ends its own programs, so nothing is lost.
                After=*|Before=*|PartOf=*|Wants=*|SourcePath=*|Description=*|Documentation=*|CollectMode=*|SyslogIdentifier=*) ;;
                Nice=*)
                    nice=${value#*=}
                    case "${nice#[-+]}" in ''|*[!0-9]*) exit 2 ;; esac ;;
                RuntimeMaxSec=*)
                    max_time=${value#*=}
                    case "$max_time" in infinity) max_time="" ;; *) max_time=$(seconds "$max_time") || exit 2 ;; esac ;;
                WorkingDirectory=*) option=--working-directory; value=${value#*=}; value=${value#-} ;;
                Environment=*) option=--setenv; value=${value#*=} ;;
                # systemd also ignores cgroup limits whose controllers it was
                # not given, as in most user sessions. Say so instead of
                # refusing to run the program.
                Memory*=*|CPUWeight=*|CPUQuota*=*|StartupCPU*=*|IO*=*|StartupIO*=*|Tasks*=*|ManagedOOM*=*|OOMScoreAdjust=*|Delegate=*|*Accounting=*)
                    echo "Portal: Android manages resources; not applied: $value" >&2 ;;
                StandardInput=null) stdin_null=1 ;;
                StandardOutput=null) stdout_null=1 ;;
                StandardError=null) stderr_null=1 ;;
                # Without a journal, output goes where it goes by default.
                StandardOutput=inherit|StandardOutput=journal|StandardOutput=syslog|StandardOutput=kmsg) stdout_null=0 ;;
                StandardError=inherit|StandardError=journal|StandardError=syslog|StandardError=kmsg) stderr_null=0 ;;
                *) echo "Portal: option requires a systemd manager: --property=$value" >&2; exit 2 ;;
            esac ;;
    esac
    case "$option" in
        --working-directory) [ "$value" = "~" ] && value=$HOME; [ -n "$value" ] && CDPATH='' cd -- "$value" || exit 1 ;;
        --setenv|-E)
            case "${value%%=*}" in ''|[0-9]*|*[!a-zA-Z0-9_]*) exit 2 ;; esac
            export "$value" || exit 2 ;;
    esac
    option=""
done

[ "$shell_mode" -eq 0 ] || [ "$#" -gt 0 ] || set -- "${SHELL:-/bin/sh}"
[ "$#" -gt 0 ] || exit 2
# Set here and inherited, so a missing program is still reported as such.
[ -z "$nice" ] || renice -n "$nice" -p "$$" >/dev/null 2>&1
if [ -n "$max_time" ]; then
    # Behind `timeout`, a missing program would look like one that started.
    command -v -- "$1" >/dev/null 2>&1 || { echo "Portal: launch failed: $1 not found" >&2; exit 127; }
    foreground=""
    # One the caller waits for keeps the caller's terminal.
    if [ "$scope_mode" -eq 1 ] || [ "$wait_mode" -eq 1 ]; then foreground=--foreground; fi
    set -- timeout $foreground -k 10 "$max_time" "$@"
fi
# A service is started with SIGPIPE ignored; a scope is the caller's own child.
[ "$scope_mode" -eq 1 ] || trap '' PIPE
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
import os, signal, subprocess, sys
signal.signal(signal.SIGXFSZ, signal.SIG_DFL)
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
    subprocess.Popen(cmd, start_new_session=True, restore_signals=False, stdin=subprocess.DEVNULL,
                     stdout=stdout, stderr=stderr)
except OSError as error:
    print("Portal: launch failed:", error, file=sys.stderr)
    sys.exit(127 if isinstance(error, FileNotFoundError) else 126)
finally:
    if output is not None:
        output.close()
' "$stdout_null" "$stderr_null" "$@"
