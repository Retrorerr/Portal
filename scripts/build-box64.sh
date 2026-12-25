#!/usr/bin/env bash
set -euo pipefail

# Build the ARM64 Box64 used by Portal, with the fixes in patches/box64, and
# pack the x86 libraries it has no ARM replacement for.
# Requires CMake, Ninja, Python 3, and aarch64-linux-gnu-gcc/binutils.
repo=$(cd "$(dirname "$0")/.." && pwd)
# After 0.4.4: older ones mix the memory of a program with that of the ARM
# libraries, which ends browsers and Electron programs
version=37a6acf7ad84c411861ce776d7dd145f2c53784d
source_name=box64-$version.tar.gz
archive=${1:-"$repo/target/$source_name"}
output=${2:-"$repo/assets/guest-arm64/portal-box64"}
libraries=${3:-"$repo/assets/guest-arm64/portal-box64-libs.tar"}
if [ ! -f "$archive" ]; then
    mkdir -p "$(dirname "$archive")"
    curl --fail --location --output "$archive" \
        "https://github.com/ptitSeb/box64/archive/$version.tar.gz"
fi
printf '%s  %s\n' ef64ffc484c14a87051834d7f489fcd3536667b5b7ab4421923ea5c4a6f72f70 "$archive" | sha256sum --check --status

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
    -DARM64=ON -DARM_DYNAREC=ON -DBOX32=ON -DNOGIT=ON
cmake --build "$scratch/build" --target box64 --parallel "${BOX64_BUILD_JOBS:-$(nproc)}"
aarch64-linux-gnu-strip --strip-unneeded "$scratch/build/box64"
install -m 755 "$scratch/build/box64" "$output"

# Debian has these in its multiarch packages; Arch Linux ARM has none. A
# program's own copy and the system's are still found first. Shims for a single
# program stay out.
for folder in x64lib:x86_64 x86lib:i386; do
    mkdir -p "$scratch/libs/${folder#*:}"
    find "$source_dir/${folder%:*}" -type f -name 'lib*' ! -name '*_shim.so*' \
        -exec install -m 755 -t "$scratch/libs/${folder#*:}" {} +
done
tar --create --file "$libraries" --directory "$scratch/libs" --sort=name \
    --owner=0 --group=0 --numeric-owner --mtime=@0 .
