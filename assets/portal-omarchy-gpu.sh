#!/bin/bash
# Portal's Adreno graphics for Omarchy, kept beside Omarchy's own packages.
#
# Android lets apps reach the GPU only through KGSL, which Omarchy's Mesa and
# Xwayland don't drive. Portal's builds of them (the mesa, vulkan-freedreno
# and xorg-xwayland packages of the ArchPortal [portal] repository, built for
# Arch Linux ARM like Omarchy's own base) are unpacked under
# /usr/local/lib/portal/gpu and chosen by the session environment. Omarchy's
# pacman database, repositories, channels and updates never see them.
#
#   portal-omarchy-gpu --check    exit 0 when the current overlay loads
#   portal-omarchy-gpu --install  fetch the newest overlay, keep the old one
#                                 unless the new one loads against this system
#   portal-omarchy-gpu --ensure   --install only when --check fails
set -euo pipefail

base=/usr/local/lib/portal/gpu
work=
repo=https://github.com/Retrorerr/ArchPortal/releases/download/repo-aarch64
packages=(mesa vulkan-freedreno xorg-xwayland)

loads() {
    local dir=$1 file out
    [[ -f $dir/.complete ]] || return 1
    local -a files=("$dir"/usr/lib/libgallium-*.so "$dir/usr/lib/dri/kgsl_dri.so"
        "$dir/usr/lib/gbm/dri_gbm.so" "$dir/usr/lib/libEGL_mesa.so.0"
        "$dir/usr/lib/libgbm.so.1" "$dir/usr/lib/libvulkan_freedreno.so" "$dir/usr/bin/Xwayland")
    for file in "${files[@]}"; do
        [[ -e $file ]] || { echo "portal-omarchy-gpu: missing ${file#"$dir"/}" >&2; return 1; }
        out=$(LD_LIBRARY_PATH="$dir/usr/lib" ldd -r "$file" 2>&1) || return 1
        if grep -Eq 'not found|undefined symbol' <<< "$out"; then
            echo "portal-omarchy-gpu: ${file#"$dir"/} no longer loads against this system:" >&2
            grep -E 'not found|undefined symbol' <<< "$out" | head -5 >&2
            return 1
        fi
    done
}

install_overlay() {
    local dest conf version file
    mkdir -p "$base"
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
    if [[ -f $dest/.complete ]] && loads "$dest"; then
        ln -sfn "$version" "$base/current.new" && mv -T "$base/current.new" "$base/current"
        return 0
    fi
    rm -rf -- "$dest.partial"
    mkdir -p "$dest.partial"
    for file in "$work"/cache/*.pkg.tar.*; do
        bsdtar -xf "$file" -C "$dest.partial" --exclude '.PKGINFO' --exclude '.BUILDINFO' \
            --exclude '.MTREE' --exclude '.INSTALL' usr
    done
    # The loader finds the overlay's driver by absolute path.
    sed -i "s|\"/usr/lib/libvulkan_freedreno.so\"|\"$dest/usr/lib/libvulkan_freedreno.so\"|" \
        "$dest.partial"/usr/share/vulkan/icd.d/freedreno_icd.*.json
    touch "$dest.partial/.complete"
    rm -rf -- "$dest"
    mv -T "$dest.partial" "$dest"
    # Switch only to an overlay that loads against this system's libraries.
    if ! loads "$dest"; then
        echo "portal-omarchy-gpu: Portal's $version graphics don't match this Omarchy yet" >&2
        return 1
    fi
    local previous=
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
    [[ ${1:-} == --ensure ]] && loads "$base/current" 2>/dev/null && exit 0
    exec sudo -n "$0" "$@"
fi

case ${1:-} in
    --check) loads "$base/current" ;;
    --install) install_overlay ;;
    --ensure) loads "$base/current" 2>/dev/null || install_overlay ;;
    *) echo "Usage: portal-omarchy-gpu --check | --install | --ensure" >&2; exit 2 ;;
esac
