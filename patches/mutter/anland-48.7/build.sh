#!/bin/bash
# Build Portal's Mutter libraries (GNOME 48 with the Anland backend).
#
# Runs as root inside Debian 13 (trixie) on ARM64, natively; CI uses
# .github/workflows/mutter-anland-arm64.yml. The source is pinned and checked:
#
#   lfdevs/mutter anland-5.13-debian-48.7-91 (Mutter 48.7, Debian's packaging
#     and quilt series, which add the Anland backend)
#   + this directory's numbered Portal patches, appended to that series
#
# gnome-shell loads the four libraries together, so they always come from one
# build. Writes to <out-dir>: the stripped libraries, the exact patched source
# tree and SHA256SUMS.
#
#   build.sh <portal-checkout> <out-dir> [portal|baseline]
#
# "baseline" skips the Portal patches. SOURCE_ONLY=1 stops once the patched
# tree is packed, to check that the patches apply.
set -euo pipefail

PORTAL=$(realpath "$1")
OUT=$(realpath -m "$2")
VARIANT=${3:-portal}

LFDEVS_MUTTER_REPO=https://github.com/lfdevs/mutter.git
LFDEVS_MUTTER_TAG=anland-5.13-debian-48.7-91
LFDEVS_MUTTER_SHA=543cedba4129f9ecaf3ab605f981cd6993fdd57d
PATCH_DIR="$PORTAL/patches/mutter/anland-48.7"
LIBRARIES=(
    libmutter-16.so.0.0.0
    mutter-16/libmutter-clutter-16.so.0.0.0
    mutter-16/libmutter-cogl-16.so.0.0.0
    mutter-16/libmutter-mtk-16.so.0.0.0
)

case "$VARIANT" in
    portal | baseline) ;;
    *) echo "unknown variant: $VARIANT" >&2; exit 2 ;;
esac

export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends \
    build-essential ca-certificates devscripts equivs git quilt xz-utils

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tree="$work/mutter-48.7"

git clone --quiet --depth 1 --branch "$LFDEVS_MUTTER_TAG" "$LFDEVS_MUTTER_REPO" "$tree"
test "$(git -C "$tree" rev-parse HEAD)" = "$LFDEVS_MUTTER_SHA"
rm -rf "$tree/.git"
if [ "$VARIANT" = portal ]; then
    for patch in "$PATCH_DIR"/[0-9][0-9][0-9][0-9]-*.patch; do
        cp "$patch" "$tree/debian/patches/"
        basename "$patch" >> "$tree/debian/patches/series"
    done
fi

cd "$tree"
QUILT_PATCHES=debian/patches quilt --quiltrc=/dev/null push -a
mkdir -p "$OUT"
source="mutter-anland-48.7-$VARIANT-source.tar.xz"
tar -C "$work" --exclude=mutter-48.7/.pc -cJf "$OUT/$source" mutter-48.7
[ "${SOURCE_ONLY:-0}" != 1 ] || exit 0

mk-build-deps --install --remove \
    --tool 'apt-get -y --no-install-recommends' debian/control

export DEB_BUILD_MAINT_OPTIONS=hardening=+all DEB_LDFLAGS_MAINT_APPEND=-Wl,-O1
eval "$(dpkg-buildflags --export=sh)"
# Only the libraries: the guest keeps Debian's typelibs, schemas and tools.
meson setup build --prefix=/usr --libdir=lib/aarch64-linux-gnu \
    --buildtype=plain --wrap-mode=nodownload \
    -Dauto_features=enabled -Degl_device=true -Dremote_desktop=true \
    -Danland=enabled -Dwayland_eglstream=false -Dtests=disabled \
    -Dintrospection=false -Ddocs=false -Dbash_completion=false
ninja -C build
DESTDIR="$work/root" ninja -C build install > /dev/null

for library in "${LIBRARIES[@]}"; do
    strip --strip-unneeded -o "$OUT/${library##*/}" \
        "$work/root/usr/lib/aarch64-linux-gnu/$library"
done
(cd "$OUT" && sha256sum ./*.so.0.0.0 "$source" | sed 's# \./# #' > SHA256SUMS)
cat "$OUT/SHA256SUMS"
