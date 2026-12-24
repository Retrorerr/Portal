#!/bin/sh
# portal-system-services start|stop|flatpak-gl
#
# Debian's system services for the Portal session: the D-Bus system bus,
# with polkit, PackageKit, UDisks and the rest started on demand through
# it, as on a native Plasma install (Discover, System Settings' admin
# pages and pkexec need them). There is no systemd, so Portal starts the
# bus itself, as root, with the desktop session. "stop" ends the bus and
# whatever it started, so nothing outlives the session.

pidfile=/run/dbus/pid
socket=/run/dbus/system_bus_socket
log=/var/log/portal-system-services.log
portal_lib=/usr/local/lib/portal
portal_bus=$portal_lib/portal-bus

# os-release names the distribution; dpkg alone does not (Arch packages it).
arch_guest() {
	grep -qsE '^ID="?(arch|archarm|omarchy)"?$' /usr/lib/os-release /etc/os-release
}

stop() {
	# Guest PIDs are Android PIDs and wrap quickly. A pidfile left by an
	# earlier app process can name an unrelated process of Portal's UID,
	# Portal itself included, so signal it only while it is still the bus.
	pid=$(cat "$pidfile" 2>/dev/null)
	case "$pid" in
	'' | *[!0-9]*) ;;
	*) [ "$(cat "/proc/$pid/comm" 2>/dev/null)" = dbus-daemon ] &&
		kill "$pid" 2>/dev/null ;;
	esac
	# One search for all of them: each reads every process on the system.
	pkill -x 'packagekitd|polkitd|udisksd|accounts-daemon|fwupd|ModemManager|upowerd' 2>/dev/null
	# A name longer than the 15 characters pkill -x compares.
	if pkill -f "flatpak-system-helper|$portal_bus" 2>/dev/null; then
		# Wait briefly so the previous daemon releases its abstract .sleep
		# socket before start() launches a replacement.
		i=0
		while pgrep -f "$portal_bus" >/dev/null 2>&1 && [ $i -lt 20 ]; do
			sleep 0.05
			i=$((i + 1))
		done
		pgrep -f "$portal_bus" >/dev/null 2>&1 &&
			pkill -KILL -f "$portal_bus" 2>/dev/null
	fi
	rm -f "$pidfile" "$socket"
}

start() {
	command -v dbus-daemon >/dev/null || return 0
	# Users and groups the services run as (messagebus/dbus, polkitd, ...);
	# the rootfs was unpacked without running their maintainer scripts.
	command -v systemd-sysusers >/dev/null && systemd-sysusers >/dev/null 2>&1
	# /var/lock normally points here. Apply the distribution's directory
	# policy before package hooks or services try to take their first lock.
	# Never run the full boot cleanup against a persistent workspace.
	if [ ! -d /run/lock ] && command -v systemd-tmpfiles >/dev/null; then
		systemd-tmpfiles --create --prefix=/run/lock >>"$log" 2>&1
	fi
	if getent passwd dbus >/dev/null; then
		dbus_user=dbus
	else
		dbus_user=messagebus
	fi
	for user in "$dbus_user" polkitd; do
		getent passwd "$user" >/dev/null ||
			useradd --system --user-group --home-dir /nonexistent \
				--shell /usr/sbin/nologin "$user" 2>/dev/null
	done
	# useradd leaves them root-only, and the bus then refuses clients.
	chmod 0644 /etc/passwd /etc/group
	for helper in /usr/lib/dbus-1.0/dbus-daemon-launch-helper /usr/lib/dbus-daemon-launch-helper; do
		if [ -e "$helper" ] && getent group "$dbus_user" >/dev/null; then
			chown "root:$dbus_user" "$helper" && chmod 4754 "$helper"
		fi
	done
	[ -d /etc/polkit-1/rules.d ] && chmod 0755 /etc/polkit-1/rules.d
	[ -f /etc/polkit-1/rules.d/49-portal-admin.rules ] && chmod 0644 /etc/polkit-1/rules.d/49-portal-admin.rules
	if [ -d /usr/local/share/dbus-1/system-services ]; then
		chmod 0755 /usr/local/share /usr/local/share/dbus-1 /usr/local/share/dbus-1/system-services 2>/dev/null
		chmod 0644 /usr/local/share/dbus-1/system-services/*.service 2>/dev/null
	fi
	[ -f /usr/share/dbus-1/system.d/portal-upower.conf ] && chmod 0644 /usr/share/dbus-1/system.d/portal-upower.conf
	# Arch's filesystem package relies on systemd-tmpfiles to link /etc/os-release.
	[ -e /etc/os-release ] || [ ! -e /usr/lib/os-release ] || ln -sf ../usr/lib/os-release /etc/os-release
	agent=/usr/lib/polkit-1/polkit-agent-helper-1
	[ -e "$agent" ] && chmod 4755 "$agent"
	[ -e /usr/bin/pkexec ] && chmod 4755 /usr/bin/pkexec
	[ -s /etc/machine-id ] || dbus-uuidgen --ensure=/etc/machine-id
	[ -e /var/lib/dbus/machine-id ] || {
		mkdir -p /var/lib/dbus
		ln -sf /etc/machine-id /var/lib/dbus/machine-id
	}
	# /run outlives sessions here; a previous bus left its pid and socket.
	stop
	mkdir -p /run/dbus
	# Where the desktop user's portal-printer listens in place of CUPS.
	mkdir -p /run/cups && chmod 1777 /run/cups
	prepare_scheduling
	dbus-daemon --system --nofork --nopidfile </dev/null >/dev/null 2>&1 &
	echo $! >"$pidfile"
	i=0
	while [ ! -S "$socket" ] && [ $i -lt 500 ]; do
		sleep 0.01
		i=$((i + 1))
	done
	start_portal_bus
	# Privileged service management uses sudo's system path instead of
	# the session PATH. Leave any administrator-provided command alone.
	control=/usr/local/lib/portal/portal-systemctl
	# Where Portal kept it before Plasma had it too.
	[ "$(readlink /usr/local/sbin/systemctl)" != /usr/local/lib/portal/omarchy-bin/systemctl ] ||
		rm -f /usr/local/sbin/systemctl
	if [ -x "$control" ] && [ -x /usr/bin/busctl ] &&
		[ ! -e /usr/local/bin/systemctl ] && [ ! -L /usr/local/bin/systemctl ] &&
		[ ! -e /usr/local/sbin/systemctl ] && [ ! -L /usr/local/sbin/systemctl ]; then
		ln -s "$control" /usr/local/sbin/systemctl
	fi
	# System services the user enabled, like sshd. In the background, so one
	# that hangs or fails can't hold up the desktop.
	if [ -x "$control" ]; then
		"$control" --system --portal-start </dev/null >/dev/null 2>>"$log" &
	fi
	refresh_ld_cache
	# app_store before the driver: on older images it is what installs
	# Flatpak. Its own subshell, since it exits on failure.
	{
		probe_bwrap
		flatpak_sandbox_env
		refresh_desktop_cache
		divert_fwupd_backend
		finish_packages
		[ -e "$app_store_marker" ] || (app_store)
		flatpak_gl_portal
	} >/dev/null 2>&1 </dev/null &
}

# Android can end Portal while dpkg is unpacking or configuring, and every
# apt install then fails until someone finishes that work.
finish_packages() {
	db=${1:-/var/lib/dpkg}
	[ -s "$db/status" ] || return 0
	ls "$db/updates" 2>/dev/null | grep -q '^[0-9]' ||
		grep -Eq '^Status: [a-z]+ [a-z]+ (unpacked|half-configured|triggers-)' "$db/status" ||
		return 0
	DEBIAN_FRONTEND=noninteractive dpkg --force-confdef --force-confold --configure -a \
		</dev/null >>"$log" 2>&1
}

# Use the distribution's existing bus policy. Only supply the unprivileged
# implementation where the host gives us no realtime scheduling rights.
prepare_scheduling() {
	service=org.freedesktop.RealtimeKit1.service
	activation=/usr/local/share/dbus-1/system-services/$service
	if grep -Eq '^Max realtime priority +0 +0 ' /proc/self/limits &&
		[ -f "/usr/share/dbus-1/system-services/$service" ] &&
		[ -x "$portal_bus" ]; then
		# One that isn't Portal's is the user's.
		if [ -e "$activation" ] || [ -L "$activation" ]; then
			grep -qs '^Exec=.*/portal-scheduling' "$activation" || return 0
		fi
		tmp=$(mktemp "$activation.XXXXXX") || return 1
		printf '%s\n' '[D-BUS Service]' 'Name=org.freedesktop.RealtimeKit1' \
			"Exec=$portal_bus $portal_lib/portal-scheduling.py" 'User=root' >"$tmp" &&
			chmod 0644 "$tmp" && mv "$tmp" "$activation" || rm -f "$tmp"
	elif grep -qs '^Exec=.*/portal-scheduling' "$activation"; then
		rm -f "$activation"
	fi
}

# Android's battery, network, display and scheduling policy for the desktop,
# started before anything could D-Bus-activate an installed upowerd, which
# would find no battery.
start_portal_bus() {
	[ -x "$portal_bus" ] && command -v python3 >/dev/null || return 0
	set -- "$portal_lib/portal-upower.py" "$portal_lib/portal-network.py" "$portal_lib/portal-udisks.py"
	# Android owns the display: this needs the per-process socket name
	# inherited from the launcher and the distribution's login1 policy.
	if [ -n "${PORTAL_SCREEN_INHIBIT_SOCKET:-}" ] &&
		[ -f /usr/share/dbus-1/system.d/org.freedesktop.login1.conf ]; then
		set -- "$@" "$portal_lib/portal-login.py"
	fi
	if grep -qs '^Exec=.*/portal-scheduling' \
		/usr/local/share/dbus-1/system-services/org.freedesktop.RealtimeKit1.service; then
		set -- "$@" "$portal_lib/portal-scheduling.py"
	fi
	"$portal_bus" "$@" </dev/null >/dev/null 2>>"$log" &
}

# The session's Mesa variables name drivers only Portal's own Mesa has;
# the runtime Mesa in a Flatpak sandbox then loads none and the app gets
# no GL at all. Unset there, the runtime's llvmpipe works everywhere, and
# Portal's GL extension (below) finds the kgsl driver through
# FD_FORCE_KGSL, which stays.
flatpak_sandbox_env() {
	command -v flatpak >/dev/null || return 0
	flatpak_env_defaults /var/lib/localdesktop/flatpak-sandbox-env-v1 \
		MESA_LOADER_DRIVER_OVERRIDE GALLIUM_DRIVER >/dev/null 2>&1
}

# Whether the override listing $2 already decides environment variable $1,
# as a value under [Environment] or as an explicit unset. Plain shell: a new
# image has no awk until a later setup stage restores its alternative.
flatpak_override_names_env() {
	compat_section=
	while IFS= read -r compat_line; do
		case "$compat_line" in
		"["*) compat_section=$compat_line ;;
		"$1="*) [ "$compat_section" = "[Environment]" ] && return 0 ;;
		unset-environment=*)
			case ";${compat_line#*=};" in
			*";$1;"*) return 0 ;;
			esac
			;;
		esac
	done <<COMPAT_OVERRIDES
$2
COMPAT_OVERRIDES
	return 1
}

# Launchers can omit the desktop's GPU variables. System-installed Flatpaks
# still need the Portal GL extension's KGSL defaults inside the sandbox.
# Add missing defaults once; explicit values, explicit
# unsets and later removals remain the user's choices. User/app overrides
# and flatpak run --env also retain their normal precedence.
flatpak_env_defaults() {
	compat_env_marker=$1
	shift
	# All declarations are fixed internal environment names or NAME=value
	# defaults without spaces. An unvalued name requests an explicit unset.
	compat_defaults="$*"
	[ -e "$compat_env_marker" ] && return 0
	compat_overrides=$(flatpak override --system --show) || return 1
	set --
	for compat_default in $compat_defaults; do
		compat_name=${compat_default%%=*}
		if flatpak_override_names_env "$compat_name" "$compat_overrides"; then
			continue
		fi
		case "$compat_default" in
		*=*) set -- "$@" "--env=$compat_default" ;;
		*) set -- "$@" "--unset-env=$compat_default" ;;
		esac
	done
	[ "$#" -eq 0 ] || flatpak override --system "$@" || return 1
	mkdir -p "${compat_env_marker%/*}" || return 1
	compat_env_tmp=$(mktemp "${compat_env_marker%/*}/.environment-XXXXXX") || return 1
	if printf '1\n' >"$compat_env_tmp" && mv -f "$compat_env_tmp" "$compat_env_marker"; then
		return 0
	fi
	rm -f "$compat_env_tmp"
	return 1
}

flatpak_kgsl_env_default() {
	flatpak_env_defaults "$1/environment-v1" \
		FD_FORCE_KGSL=1 FD_KGSL_ENABLE_DMABUF=1 TURNIP_KMD=kgsl || return 1
	flatpak_env_defaults "$1/environment-v2" \
		disable_explicit_sync_heuristic=true
}

# Portal's KGSL Mesa for Flatpak apps: org.freedesktop.Platform.GL.portal,
# built from the same source as the workspace's own driver, one bundle per
# freedesktop runtime branch. FLATPAK_GL_DRIVERS (session env) lists it
# first. Without it a Flatpak app's runtime Mesa is llvmpipe, which draws
# every frame on the CPU, pegs all cores and stutters the whole desktop.
# Every supported branch is installed up front, whether or not an app
# needs it yet, so an app installed later has GPU GL on its first start:
# first setup runs "flatpak-gl" before the desktop starts, and each session
# start repeats the (otherwise instant) check in the background for setups
# that were offline, images without Flatpak until app_store, and pin bumps.
#
# An installed driver names the Flatpak builds that belong to it
# (patches/mesa/package.sh), so Flatpak apps move with it on Debian, Arch and
# Omarchy. The pins below serve drivers from before that.
driver_release_files="/usr/share/portal-driver/release
/usr/local/lib/portal/gpu/current/usr/share/portal-driver/release"
flatpak_gl_tag=flatpak-gl-portal-26.3.0-20261205
flatpak_gl_branches="24.08 25.08 26.08"
flatpak_gl_sha256() {
	if [ -n "$driver_release" ]; then
		sed -n "s/^flatpak-$1=\([0-9a-f]\{64\}\)$/\1/p" "$driver_release"
		return
	fi
	case "$1" in
	24.08) echo 935f8853338b84c9176fe51994ce4430f853ab252f1d16094628ce0f39ce39ea ;;
	25.08) echo daf6bf7da25a043a4865342c797ddcae0bce5836b168598045c32fb23e12faa5 ;;
	26.08) echo 4f399ecb2f08532a331b6e4b304abc82ea8c1059e861cea44235ac0b81b9d8c8 ;;
	esac
}
find_driver_release() {
	driver_release=
	for file in $driver_release_files; do
		[ -r "$file" ] || continue
		tag=$(sed -n 's/^tag=\(mesa-[0-9A-Za-z.-]*\)$/\1/p' "$file")
		[ -n "$tag" ] || continue
		driver_release=$file
		flatpak_gl_tag=$tag
		break
	done
	flatpak_gl_url=https://github.com/Retrorerr/Portal/releases/download/$flatpak_gl_tag
}
flatpak_gl_portal() {
	local log=/var/log/portal-flatpak-gl.log
	[ -e /dev/kgsl-3d0 ] && command -v flatpak >/dev/null || return 0
	state=/var/lib/localdesktop/flatpak-gl-portal
	failed=0
	find_driver_release
	flatpak_kgsl_env_default "$state" >>"$log" 2>&1 || failed=1
	for branch in $flatpak_gl_branches; do
		sha=$(flatpak_gl_sha256 "$branch")
		[ -n "$sha" ] || continue
		# "flatpak uninstall --unused" removes it too, state file or not.
		[ "$(cat "$state/$branch" 2>/dev/null)" = "$sha" ] &&
			[ -e "/var/lib/flatpak/runtime/org.freedesktop.Platform.GL.portal/aarch64/$branch/active" ] &&
			continue
		{
			bundle=$(mktemp) || continue
			if curl -fsSL --connect-timeout 10 --speed-limit 1024 --speed-time 20 \
				--retry 2 -o "$bundle" \
				"$flatpak_gl_url/org.freedesktop.Platform.GL.portal-$branch-aarch64.flatpak" &&
				echo "$sha  $bundle" | sha256sum -c - &&
				flatpak install --system -y --noninteractive --reinstall 					--bundle "$bundle"; then
				mkdir -p "$state" && echo "$sha" >"$state/$branch"
			else
				failed=1
			fi
			rm -f "$bundle"
		} >>"$log" 2>&1
	done
	return $failed
}

# Portal stages libraries for the library path (its GLEW, listed by
# /etc/ld.so.conf.d/00-portal-glew.conf) from outside the guest, where
# ldconfig can't run; package installs re-run it afterwards anyway.
refresh_ld_cache() {
	for path in /etc/ld.so.conf.d/00-portal-*.conf /usr/local/lib/portal-glew/*.so.*; do
		[ "$path" -nt /etc/ld.so.cache ] || continue
		ldconfig
		return
	done
}

# Register changed portable-app handlers without replacing mimeapps.list or
# the user's preferred applications. KDE also refreshes its service cache.
refresh_desktop_cache() {
	command -v update-desktop-database >/dev/null || return 0
	[ /usr/share/applications/portal-run.desktop -nt /usr/share/applications/mimeinfo.cache ] || return 0
	update-desktop-database /usr/share/applications >>"$log" 2>&1
}

# Discover's firmware backend: fwupd finds no devices here (an app has no
# firmware to flash), and Discover 6.3 then never ends that backend's
# fetch, leaving Updates on "Fetching..." for good. A diversion keeps the
# plugin out across upgrades; fwupd itself stays for anything else.
divert_fwupd_backend() {
	if ! arch_guest && command -v dpkg-divert >/dev/null; then
		for plugin in /usr/lib/*/qt6/plugins/discover/fwupd-backend.so; do
			[ -e "$plugin" ] || continue
			[ "$(dpkg-divert --truename "$plugin")" = "$plugin" ] || continue
			dpkg-divert --local --rename --divert "${plugin%.so}.portal-disabled" \
				--add "$plugin" >/dev/null 2>&1
		done
	else
		for plugin in /usr/lib/qt6/plugins/discover/fwupd-backend.so; do
			[ -e "$plugin" ] && mv -f "$plugin" "${plugin%.so}.portal-disabled" 2>/dev/null
		done
	fi
}

# Record compatibility, not a guarantee of host-level isolation.
probe_bwrap() {
	[ -x /usr/bin/bwrap ] || { rm -f /run/portal-bwrap-ok; : >/run/portal-bwrap-failed; return 0; }
	# As the desktop user, who runs the sandboxes. The last start's answer
	# holds until this one is in.
	user=$(getent passwd 1000 | cut -d: -f1)
	if output=$(timeout 10 runuser -u "${user:-root}" -- /usr/bin/bwrap \
		--unshare-all --share-net --die-with-parent \
		--ro-bind / / --proc /proc --dev /dev --tmpfs /tmp \
		/bin/true </dev/null 2>&1); then
		rm -f /run/portal-bwrap-failed
		date -u >/run/portal-bwrap-ok
		echo "$(date '+%F %T') bwrap probe passed" >>"$log"
	else
		status=$?
		rm -f /run/portal-bwrap-ok
		: >/run/portal-bwrap-failed
		echo "$(date '+%F %T') bwrap probe failed ($status): $output" >>"$log"
	fi
}

# Discover with its Debian (PackageKit) and Flatpak backends, as on a
# native Debian Plasma install. Images built before they were part of
# the rootfs get them once, in the background, when the network allows.
app_store_marker=/var/lib/localdesktop/app-store-v1
app_store() {
	local log=/var/log/portal-app-store.log
	missing=
	if ! arch_guest && command -v dpkg-query >/dev/null; then
		for package in plasma-discover plasma-discover-backend-flatpak flatpak \
			packagekit packagekit-tools pkexec appstream; do
			dpkg-query -W -f='${Status}' "$package" 2>/dev/null |
				grep -q 'install ok installed' || missing="$missing $package"
		done
	fi
	{
		if [ -n "$missing" ]; then
			export DEBIAN_FRONTEND=noninteractive
			dpkg --configure -a
			apt-get -o DPkg::Lock::Timeout=900 -q update &&
				apt-get -o DPkg::Lock::Timeout=900 install -y \
					--no-install-recommends --no-remove $missing
			status=$?
			chmod 0644 /etc/passwd /etc/group
			[ $status -eq 0 ] || exit 1
		fi
		if command -v flatpak >/dev/null; then
			flatpak remote-add --system --if-not-exists flathub \
				https://dl.flathub.org/repo/flathub.flatpakrepo || exit 1
		fi
		mkdir -p "${app_store_marker%/*}" && : >"$app_store_marker"
	} >>"$log" 2>&1
}

case "$1" in
start) start ;;
stop)
	[ ! -d /run/portal-systemd ] || /usr/local/lib/portal/portal-systemctl --system --portal-stop 2>/dev/null
	stop
	;;
flatpak-gl) flatpak_gl_portal || exit 1 ;;
*) echo "usage: $0 start|stop|flatpak-gl" >&2; exit 2 ;;
esac
exit 0
