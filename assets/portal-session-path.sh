# shellcheck shell=sh
# Portal's stand-ins for systemd's commands (systemd-run, systemctl, loginctl)
# only work while they come before the real ones, which need a running systemd.
# A script in plasma-workspace/env may have put /usr/bin first: Caelestia writes
# one, and then no app it launches opens. localdesktop-startplasma links this as
# the last script Plasma reads. Folders of the user's own stay where they are.
portal_path=''
portal_system=''
portal_rest="${PATH:-}:"
while [ -n "$portal_rest" ]; do
    portal_dir=${portal_rest%%:*}
    portal_rest=${portal_rest#*:}
    case "$portal_dir" in
        '') continue ;;
        /usr/local/lib/portal/kde-bin | /usr/local/sbin | /usr/local/bin | /usr/sbin | /usr/bin | /sbin | /bin)
            [ -z "$portal_system" ] || continue
            portal_system=1
            portal_dir=/usr/local/lib/portal/kde-bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
            ;;
    esac
    portal_path="${portal_path:+$portal_path:}$portal_dir"
done
[ -z "$portal_system" ] || export PATH="$portal_path"
unset portal_path portal_system portal_rest portal_dir
