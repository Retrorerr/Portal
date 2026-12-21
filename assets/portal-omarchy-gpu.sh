#!/bin/bash
# Portal's Android runtime overlay for Omarchy, kept beside its own packages.
#
# Android lets apps reach the GPU only through KGSL, which Omarchy's Mesa and
# Xwayland don't drive. Portal's builds of them (the mesa, vulkan-freedreno
# and xorg-xwayland packages of the ArchPortal [portal] repository, built for
# Arch Linux ARM like Omarchy's own base) are unpacked under
# /usr/local/lib/portal/gpu and chosen by the session environment. Omarchy's
# pacman database, repositories, channels and updates never see them.
# The same private prefix provides ArchPortal's TCP package-build IPC
# for the whole session. Android kernels omit System V message queues.
#
#   portal-omarchy-gpu --check    exit 0 when the current overlay loads
#   portal-omarchy-gpu --install  fetch the newest overlay, keep the old one
#                                 unless the new one loads against this system
#   portal-omarchy-gpu --ensure   --install only when --check fails
set -euo pipefail
umask 022

base=/usr/local/lib/portal/gpu
work=
repo=https://github.com/Retrorerr/ArchPortal/releases/download/repo-aarch64
packages=(mesa vulkan-freedreno xorg-xwayland fakeroot)
# The distribution those packages are built against.
arch=http://mirror.archlinuxarm.org/aarch64

check_elfs() {
    local dir=$1 file out
    shift
    for file in "$@"; do
        [[ -e $file ]] || { echo "portal-omarchy-gpu: missing ${file#"$dir"/}" >&2; return 1; }
        out=$(LD_LIBRARY_PATH="$dir/usr/lib" ldd -r "$file" 2>&1) || return 1
        if grep -Eq 'not found|undefined symbol' <<< "$out"; then
            echo "portal-omarchy-gpu: ${file#"$dir"/} no longer loads against this system:" >&2
            grep -E 'not found|undefined symbol' <<< "$out" | head -5 >&2
            return 1
        fi
    done
}

# The sonames the overlay needs and neither it nor the system has.
missing_libraries() {
    local dir=$1
    LD_LIBRARY_PATH="$dir/usr/lib" ldd "$dir"/usr/lib/libgallium-*.so \
        "$dir/usr/lib/dri/kgsl_dri.so" "$dir/usr/lib/gbm/dri_gbm.so" \
        "$dir/usr/lib/libEGL_mesa.so.0" "$dir/usr/lib/libgbm.so.1" \
        "$dir/usr/lib/libvulkan_freedreno.so" "$dir/usr/bin/Xwayland" "$dir/usr/bin/faked" \
        2>/dev/null | awk '$2 == "=>" && $3 == "not" && $4 == "found" { print $1 }' | sort -u
}

# Omarchy's channels trail Arch Linux ARM, so a library Portal's packages were
# built against can have a newer soname than the system's. Keep that library
# beside them, from its signed package; the system's own copy is untouched.
supply_libraries() {
    local dir=$1 conf=$work/arch.conf round lib file missing targets
    # A supplied library can need another one.
    for round in 1 2 3; do
        missing=$(missing_libraries "$dir") || true
        [[ -n $missing ]] || return 0
        targets=()
        for lib in $missing; do
            [[ $lib =~ ^(.+\.so)\.([0-9][0-9.]*)$ ]] || return 1
            targets+=("${BASH_REMATCH[1]}=${BASH_REMATCH[2]}-64")
        done
        cat > "$conf" <<EOF
[options]
Architecture = aarch64
DisableSandbox
SigLevel = Required DatabaseOptional
[core]
Server = $arch/core
[extra]
Server = $arch/extra
EOF
        rm -rf -- "$work/libs"
        mkdir -p "$work/libdb" "$work/libcache" "$work/libs"
        pacman --config "$conf" --dbpath "$work/libdb" --cachedir "$work/libcache" \
            --logfile /dev/null --noconfirm --noprogressbar -Sywdd "${targets[@]}" >&2 || return 1
        for file in "$work"/libcache/*.pkg.tar.*; do
            [[ $file == *.sig ]] || bsdtar -xf "$file" -C "$work/libs" usr/lib || return 1
        done
        for lib in $missing; do
            cp -L -- "$work/libs/usr/lib/$lib" "$dir/usr/lib/$lib" || return 1
        done
    done
}

loads() {
    local dir=$1
    [[ -f $dir/.complete ]] || return 1
    check_elfs "$dir" "$dir"/usr/lib/libgallium-*.so "$dir/usr/lib/dri/kgsl_dri.so" \
        "$dir/usr/lib/gbm/dri_gbm.so" "$dir/usr/lib/libEGL_mesa.so.0" \
        "$dir/usr/lib/libgbm.so.1" "$dir/usr/lib/libvulkan_freedreno.so" "$dir/usr/bin/Xwayland"
}

loads_ipc() {
    local dir=$1
    [[ -f $dir/.android-ipc && -x $dir/usr/bin/fakeroot ]] || return 1
    check_elfs "$dir" "$dir/usr/bin/faked" "$dir"/usr/lib/libfakeroot/libfakeroot-*.so
}

current_overlay() {
    loads "$base/current" && loads_ipc "$base/current"
}

install_overlay() {
    local dest conf version file previous old
    mkdir -p "$base"
    chmod 0755 "$base"
    exec 9>"$base/.install.lock"
    flock -x 9
    rm -rf -- "$base"/.fetch.*
    work=$(mktemp -d "$base/.fetch.XXXXXXXX")
    # EXIT, not RETURN: set -e leaves the script without returning.
    trap 'rm -rf -- "${work:-}"' EXIT
    conf=$work/pacman.conf
    # A private database for the [portal] repository alone. It never touches
    # /etc/pacman.conf or /var/lib/pacman.
    cat > "$conf" <<EOF
[options]
Architecture = aarch64
DisableSandbox
[portal]
SigLevel = Optional TrustAll
Server = $repo
EOF
    mkdir -p "$work/db" "$work/cache"
    pacman --config "$conf" --dbpath "$work/db" --cachedir "$work/cache" \
        --logfile /dev/null --noconfirm --noprogressbar -Sywdd "${packages[@]}" >&2
    version=$(cd "$work/cache" && ls ./*.pkg.tar.* | sed 's|^\./||; s|-aarch64\.pkg\.tar\..*||' | sort | tr '\n' '+' | sed 's/+$//')
    dest=$base/$version
    if loads "$dest" && loads_ipc "$dest"; then
        chmod 0755 "$dest"
        ln -sfn "$version" "$base/current.new" && mv -T "$base/current.new" "$base/current"
        return 0
    fi
    rm -rf -- "$dest.partial"
    mkdir -m 0755 -p "$dest.partial"
    for file in "$work"/cache/*.pkg.tar.*; do
        bsdtar -xf "$file" -C "$dest.partial" --exclude '.PKGINFO' --exclude '.BUILDINFO' \
            --exclude '.MTREE' --exclude '.INSTALL' usr
    done
    # Relocate the compiled-in installation prefix in shell launchers.
    # Keep libraries and helper binaries paired within this version even
    # if another version becomes current while a package build is running.
    for file in "$dest.partial"/usr/bin/*; do
        [[ -f $file && ! -L $file ]] || continue
        if [[ $(head -c 2 "$file") == '#!' ]]; then
            sed -i "s|=/usr\\>|=$dest/usr|g" "$file"
        fi
    done
    # The loader finds the overlay's driver by absolute path.
    sed -i "s|\"/usr/lib/libvulkan_freedreno.so\"|\"$dest/usr/lib/libvulkan_freedreno.so\"|" \
        "$dest.partial"/usr/share/vulkan/icd.d/freedreno_icd.*.json
    chmod 0755 "$dest.partial"
    touch "$dest.partial/.complete" "$dest.partial/.android-ipc"
    supply_libraries "$dest.partial" || true
    # Validate the staged tree before touching any live overlay directory.
    if ! loads "$dest.partial" || ! loads_ipc "$dest.partial"; then
        rm -rf -- "$dest.partial"
        echo "portal-omarchy-gpu: Portal's $version graphics don't match this Omarchy yet" >&2
        return 1
    fi
    old=
    if [[ -e $dest ]]; then
        old="$dest.old.$$"
        rm -rf -- "$old"
        mv -T "$dest" "$old"
    fi
    mv -T "$dest.partial" "$dest"
    [[ -z $old ]] || rm -rf -- "$old"
    previous=$(readlink "$base/current" 2>/dev/null || true)
    ln -sfn "$version" "$base/current.new"
    mv -T "$base/current.new" "$base/current"
    # Keep the active overlay and the one it replaced.
    for file in "$base"/*/; do
        file=${file%/}
        case ${file##*/} in current | "$version" | "$previous") continue ;; esac
        rm -rf -- "$file"
    done
}

# Only root may change the overlay; the session runs as the desktop user,
# whose sudo needs no password.
if [[ ${1:-} == --install || ${1:-} == --ensure ]] && (( EUID != 0 )); then
    [[ ${1:-} == --ensure ]] && current_overlay 2>/dev/null && exit 0
    exec sudo -n "$0" "$@"
fi

case ${1:-} in
    --check) current_overlay ;;
    --install) install_overlay ;;
    --ensure)
        current_overlay 2>/dev/null && exit 0
        # A previous graphics-only installation can still boot offline.
        # Run the installer in a separate shell so errexit stays effective.
        "$0" --install || loads "$base/current"
        ;;
    *) echo "Usage: portal-omarchy-gpu --check | --install | --ensure" >&2; exit 2 ;;
esac
