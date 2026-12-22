#!/bin/bash
# Make the driver's source archive: the Mesa tag of source.env with series/
# applied. Everything else is built from this archive.
#
#   build-source.sh <out-dir>
#
# MESA_TAG, MESA_COMMIT and DRIVER_VERSION from the environment win over
# source.env, so a new upstream tag can be tried before moving to it. Writes
#
#   portal-mesa-<version>.tar.xz
#
# Needs git, curl, tar and xz.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
OUT=$(realpath -m "$1")
tag=${MESA_TAG:-} commit=${MESA_COMMIT:-} version=${DRIVER_VERSION:-}
. "$HERE/source.env"
MESA_TAG=${tag:-$MESA_TAG} MESA_COMMIT=${commit:-$MESA_COMMIT} DRIVER_VERSION=${version:-$DRIVER_VERSION}

[[ $DRIVER_VERSION =~ ^[0-9]+\.[0-9]+\.[0-9]+-[0-9]{8}$ ]] ||
    { echo "bad DRIVER_VERSION: $DRIVER_VERSION" >&2; exit 2; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
src=$work/portal-mesa-$DRIVER_VERSION
git -c advice.detachedHead=false clone --quiet --depth 1 --branch "$MESA_TAG" "$MESA_REPO" "$src"
[[ $(git -C "$src" rev-parse HEAD) == "$MESA_COMMIT" ]] ||
    { echo "$MESA_TAG is not $MESA_COMMIT" >&2; exit 1; }
upstream=$(cut -d- -f1 "$src/VERSION")
[[ $upstream == "${DRIVER_VERSION%-*}" ]] ||
    { echo "$MESA_TAG is Mesa $upstream, DRIVER_VERSION says $DRIVER_VERSION" >&2; exit 1; }

export GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=user.name GIT_CONFIG_VALUE_0=Portal \
    GIT_CONFIG_KEY_1=user.email GIT_CONFIG_VALUE_1=portal@localhost
stamp=$(git -C "$src" show -s --format=%cI HEAD)
for patch in "$HERE"/series/[0-9][0-9][0-9][0-9]-*.patch; do
    echo "Applying ${patch##*/}"
    git -C "$src" am --quiet --committer-date-is-author-date "$patch"
done

# Every build names the same version (glxinfo, vulkaninfo, libgallium's file
# name), whichever system it is for.
echo "${DRIVER_VERSION%-*}-portal${DRIVER_VERSION#*-}" > "$src/VERSION"

# Debian and older Flatpak SDKs ship an older wayland-protocols than Mesa
# needs, and Flatpak builds run offline: carry the copy Mesa's wrap names.
wrap=$src/subprojects/wayland-protocols.wrap
field() { sed -n "s/^$1 *= *//p" "$wrap"; }
curl -fsSL --retry 4 -o "$work/protocols" "$(field source_url)"
echo "$(field source_hash)  $work/protocols" | sha256sum -c --quiet
tar -xf "$work/protocols" -C "$src/subprojects"
[[ -d $src/subprojects/$(field directory) ]]

git -C "$src" add -Af
GIT_AUTHOR_DATE=$stamp GIT_COMMITTER_DATE=$stamp \
    git -C "$src" commit --quiet -m "Portal driver $DRIVER_VERSION"
mkdir -p "$OUT"
name=portal-mesa-$DRIVER_VERSION
git -C "$src" archive --prefix="$name/" HEAD | xz -T1 > "$OUT/$name.tar.xz"
ls -l "$OUT/$name.tar.xz"
