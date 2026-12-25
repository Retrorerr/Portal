#!/bin/bash
# Build the driver for Debian workspaces: OpenGL, Vulkan (Turnip) and hardware
# video decoding (the termuxva VA-API driver) in one tree.
#
#   build-debian.sh <portal-mesa-….tar.xz> <out-dir>
#
# Runs as root in Debian 13 (trixie) on ARM64. For a quicker local build,
# SKIP_DEPS=1 leaves the build dependencies alone, MESON_CROSS names a cross
# file (with STRIP) and MESON_ARGS adds options to the main build. Writes
# <out-dir>/debian-tree.tar.gz, which package.sh turns into the release asset
# that src/android/guest/mesa_layer.rs downloads.
set -euo pipefail

SOURCE=$(realpath "$1")
OUT=$(realpath -m "$2")

if [[ ${SKIP_DEPS:-} != 1 ]]; then
    export DEBIAN_FRONTEND=noninteractive
    sed -i 's/^Types: deb$/Types: deb deb-src/' /etc/apt/sources.list.d/debian.sources
    apt-get update
    apt-get build-dep -y mesa
    apt-get install -y --no-install-recommends ca-certificates libxfixes-dev libarchive-dev libva-dev
fi

work=${WORK:-$(mktemp -d)}
[[ -n ${WORK:-} ]] || trap 'rm -rf "$work"' EXIT
mkdir -p "$work/src"
[[ -e $work/src/meson.build ]] || tar -xf "$SOURCE" -C "$work/src" --strip-components=1

# lfdevs' options for their Debian release. libdisplay-info stays out: not
# every workspace has it, and Turnip would not load without it. OpenGL ES 1
# stays in: EGL searches for configs of that version unless told otherwise,
# and GTK 4 finds no OpenGL when there are none.
read -ra extra <<< "${MESON_ARGS:-}"
[[ -e $work/build/build.ninja ]] || meson setup "$work/build" "$work/src" \
    --prefix=/usr \
    --libdir=lib/aarch64-linux-gnu \
    -Dplatforms=x11,wayland \
    -Dgallium-drivers=freedreno,zink,virgl,llvmpipe \
    -Dgallium-va=disabled \
    -Dgallium-mediafoundation=disabled \
    -Dvulkan-drivers=freedreno \
    -Dvulkan-layers= \
    -Ddisplay-info=disabled \
    -Degl=enabled \
    -Dgles2=enabled \
    -Dglvnd=enabled \
    -Dglx=dri \
    -Dlibunwind=disabled \
    -Dintel-rt=disabled \
    -Dmicrosoft-clc=disabled \
    -Dvalgrind=disabled \
    -Dgles1=enabled \
    -Dfreedreno-kmds=kgsl \
    -Dbuildtype=release \
    -Db_ndebug=true \
    ${MESON_CROSS:+--cross-file "$MESON_CROSS"} "${extra[@]}"
ninja -C "$work/build"

# The video driver is one self-contained library without LLVM: Flatpak apps
# load the same file (assets/portal-flatpak-bwrap.py), and their sandboxes
# have no libLLVM.
[[ -e $work/build-va/build.ninja ]] || meson setup "$work/build-va" "$work/src" \
    -Dplatforms=x11,wayland \
    -Dgallium-drivers=freedreno \
    -Dgallium-va=enabled \
    -Dtermux-va-bridge=enabled \
    -Dvideo-codecs=all \
    -Dvulkan-drivers= \
    -Dllvm=disabled \
    -Dglx=disabled \
    -Degl=disabled \
    -Dgbm=disabled \
    -Dopengl=false \
    -Dgles1=disabled \
    -Dgles2=disabled \
    -Dvalgrind=disabled \
    -Dlibunwind=disabled \
    -Dlmsensors=disabled \
    -Dzstd=enabled \
    -Dfreedreno-kmds=kgsl \
    -Dbuildtype=release \
    -Db_ndebug=true \
    ${MESON_CROSS:+--cross-file "$MESON_CROSS"}
ninja -C "$work/build-va" src/gallium/targets/va/libgallium_drv_video.so

rm -rf "$work/install"
DESTDIR=$work/install meson install -C "$work/build" --quiet --no-rebuild
install -m644 "$work/build-va/src/gallium/targets/va/libgallium_drv_video.so" \
    "$work/install/usr/lib/aarch64-linux-gnu/dri/termuxva_drv_video.so"
"${STRIP:-strip}" --strip-unneeded "$work/install/usr/lib/aarch64-linux-gnu/dri/termuxva_drv_video.so"

# Portal overlays the driver on Debian's Mesa; nothing builds against it.
rm -rf "$work/install/usr/include" "$work/install/usr/share/wayland-protocols" \
    "$work/install/usr/share/pkgconfig" "$work/install/usr/lib/aarch64-linux-gnu/pkgconfig"

mkdir -p "$OUT"
tar --owner=0 --group=0 -zcf "$OUT/debian-tree.tar.gz" -C "$work/install" .
ls -l "$OUT/debian-tree.tar.gz"
