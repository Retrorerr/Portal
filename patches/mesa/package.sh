#!/bin/bash
# Turn the builds into the assets of one driver release.
#
#   package.sh <dir with the builds> <out-dir>
#
# The input holds portal-mesa-<version>.tar.xz, debian-tree.tar.gz and the
# three Flatpak bundles. The output adds portal-driver.release, which names
# the driver and its Flatpak bundles. It ships inside the Debian and Arch
# drivers as /usr/share/portal-driver/release, so an installed driver knows
# which Flatpak build belongs to it (assets/portal-system-services.sh).
set -euo pipefail

IN=$(realpath "$1")
OUT=$(realpath -m "$2")
sources=("$IN"/portal-mesa-*.tar.xz)
[[ ${#sources[@]} == 1 && -f ${sources[0]} ]] || { echo "one source archive expected" >&2; exit 1; }
version=${sources[0]##*/portal-mesa-}
version=${version%.tar.xz}

mkdir -p "$OUT"
release=$OUT/portal-driver.release
{
    echo "version=$version"
    echo "tag=mesa-${version%-*}-devel-portal-${version#*-}"
    for branch in 24.08 25.08 26.08; do
        bundle=$IN/org.freedesktop.Platform.GL.portal-$branch-aarch64.flatpak
        echo "flatpak-$branch=$(sha256sum < "$bundle" | cut -d' ' -f1)"
        cp "$bundle" "$OUT/"
    done
} > "$release"
cp "${sources[0]}" "$OUT/"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
gzip -dc "$IN/debian-tree.tar.gz" > "$work/tree.tar"
mkdir -p "$work/add/usr/share/portal-driver"
install -m644 "$release" "$work/add/usr/share/portal-driver/release"
tar --owner=0 --group=0 -rf "$work/tree.tar" -C "$work/add" ./usr/share/portal-driver
# Portal finds the asset by this name (core::update_sources).
gzip -9nc "$work/tree.tar" > "$OUT/mesa-for-android-container_${version}_debian_trixie_arm64.tar.gz"

cd "$OUT"
rm -f SHA256SUMS
sha256sum -- * > "$work/sums"
mv "$work/sums" SHA256SUMS
cat portal-driver.release SHA256SUMS
