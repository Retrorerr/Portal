#!/bin/sh
# Portal systemd-run compatibility wrapper for systemd-free guest sessions.
# Delegates to /usr/bin/systemd-run whenever a live systemd manager is
# reachable; otherwise strips unit/scope options and runs the command directly.

user_mode=0
scope_mode=0
wait_mode=0
workdir=""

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

# Strip systemd-run options while applying --setenv and --working-directory.
while [ "$#" -gt 0 ]; do
    case "$1" in
        --)
            shift
            break
            ;;
        --user|--system|--scope|--quiet|-q|--collect|--remain-after-exit|-r|--wait|-G|--pty|-t|--pipe|-P|--no-block|--no-ask-password|--send-sighup|--same-dir|-d|--shell|-S)
            shift
            ;;
        --setenv=*)
            kv="${1#--setenv=}"
            export "$kv" 2>/dev/null || true
            shift
            ;;
        -E|--setenv)
            if [ "$#" -ge 2 ]; then
                export "$2" 2>/dev/null || true
                shift 2
            else
                shift
            fi
            ;;
        --working-directory=*)
            workdir="${1#--working-directory=}"
            shift
            ;;
        --working-directory)
            if [ "$#" -ge 2 ]; then
                workdir="$2"
                shift 2
            else
                shift
            fi
            ;;
        -p|--property|--unit|-u|--description|--slice|--uid|--gid|--nice|--service-type|--machine|-M|--host|-H)
            if [ "$#" -ge 2 ]; then
                shift 2
            else
                shift
            fi
            ;;
        --*=*)
            shift
            ;;
        -*)
            shift
            ;;
        *)
            break
            ;;
    esac
done

[ "$#" -gt 0 ] || exit 0
if [ -n "$workdir" ] && [ -d "$workdir" ]; then
    cd "$workdir" || true
fi

if [ "$scope_mode" -eq 1 ] || [ "$wait_mode" -eq 1 ]; then
    exec "$@"
fi

# Transient service mode (e.g. systemd-run --user --unit=... -- cmd):
# detach cleanly while keeping a writable log file (not /dev/null) so
# Electron/Vesktop children do not stall on closed or null stdio.
log_dir="${XDG_RUNTIME_DIR:-/tmp}"
mkdir -p "$log_dir" 2>/dev/null || true
log_file="$log_dir/portal-systemd-run.log"
if [ -f "$log_file" ] && [ "$(wc -c < "$log_file" 2>/dev/null || echo 0)" -gt 1048576 ]; then
    : > "$log_file" 2>/dev/null || true
fi
setsid "$@" </dev/null >>"$log_file" 2>&1 &
exit 0
