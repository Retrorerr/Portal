#!/bin/sh
# `systemctl` for Plasma sessions, whose programs start without systemd units.
# Power menus end the desktop through Portal's login1 service. Anything else
# reports that no manager is running, so callers use their own fallbacks.
if [ -d /run/systemd/system ]; then
    exec /usr/bin/systemctl "$@"
fi
user=0
verb=''
unit=''
for arg in "$@"; do
    case "$arg" in
        --root*|--host*|--machine*|-H*|-M*) exec /usr/bin/systemctl "$@" ;;
        --user) user=1 ;;
        -*) ;;
        *) if [ -z "$verb" ]; then verb=$arg; elif [ -z "$unit" ]; then unit=$arg; fi ;;
    esac
done
manager() {
    exec busctl --system call org.freedesktop.login1 /org/freedesktop/login1 \
        org.freedesktop.login1.Manager "$@"
}
case "$user:$verb:$unit" in
    # Stopping this target is how a systemd session logs out.
    1:stop:graphical-session.target) manager TerminateSession s '' ;;
    0:poweroff:) manager PowerOff b false ;;
    0:halt:) manager Halt b false ;;
    0:reboot:*|0:soft-reboot:) manager Reboot b false ;;
esac
exec /usr/bin/systemctl "$@"
