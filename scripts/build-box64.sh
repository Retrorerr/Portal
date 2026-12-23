#!/usr/bin/env bash
set -euo pipefail

# Build the ARM64 Box64 used by Portal, with the fixes in patches/box64, and
# pack the x86-64 C++ runtime libraries that games link against.
# Requires CMake, Ninja, Python 3, and aarch64-linux-gnu-gcc/binutils.
repo=$(cd "$(dirname "$0")/.." && pwd)
version=0.4.4
source_name=box64-$version.tar.gz
archive=${1:-"$repo/target/$source_name"}
output=${2:-"$repo/assets/guest-arm64/portal-box64"}
libraries=${3:-"$repo/assets/guest-arm64/portal-box64-libs.tar"}
if [ ! -f "$archive" ]; then
    mkdir -p "$(dirname "$archive")"
    curl --fail --location --output "$archive" \
        "https://github.com/ptitSeb/box64/archive/refs/tags/v$version.tar.gz"
fi
printf '%s  %s\n' 99c6de4f509e46ab1de15df740d0e0ea338a7790efa3f67510dfbb975cc24029 "$archive" | sha256sum --check --status

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
tar -xf "$archive" -C "$scratch"
source_dir="$scratch/box64-$version"
for change in "$repo"/patches/box64/*.patch; do
    patch --directory="$source_dir" -p1 < "$change"
done
cmake -S "$source_dir" -B "$scratch/build" -G Ninja \
    -DCMAKE_SYSTEM_NAME=Linux -DCMAKE_SYSTEM_PROCESSOR=aarch64 \
    -DCMAKE_C_COMPILER=aarch64-linux-gnu-gcc -DCMAKE_ASM_COMPILER=aarch64-linux-gnu-gcc \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_EXE_LINKER_FLAGS=-Wl,-z,max-page-size=16384 \
    -DARM64=ON -DARM_DYNAREC=ON -DNOGIT=ON
cmake --build "$scratch/build" --target box64 --parallel "${BOX64_BUILD_JOBS:-$(nproc)}"
aarch64-linux-gnu-strip --strip-unneeded "$scratch/build/box64"
install -m 755 "$scratch/build/box64" "$output"

# Debian has these in its multiarch packages; Arch Linux ARM has none. A game's
# own copy is still found first.
mkdir -p "$scratch/libs"
for name in libgcc_s.so.1 libstdc++.so.6 libpng12.so.0; do
    install -m 755 "$source_dir/x64lib/$name" "$scratch/libs/$name"
done
tar --create --file "$libraries" --directory "$scratch/libs" --sort=name \
    --owner=0 --group=0 --numeric-owner --mtime=@0 .
