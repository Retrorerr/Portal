# Nested Wayland on Arch Linux ARM

Portal uses Aquamarine 0.16.0 (SONAME 15) in the nested desktop only. The
Wayland backend forwards touch contacts and cancellation. When
`AQ_NESTED_SCALE` is set it requests fullscreen, asks the parent compositor
to pass through shortcuts while focused and renders at integer buffer scale.
The parent compositor still owns fractional scaling and Anland presentation.

Rebuild inside an Arch Linux ARM workspace with the matching Hyprland,
hyprutils, libinput, libdisplay-info, seatd, Mesa, wayland-protocols,
hyprwayland-scanner, git, GCC, Clang, CMake, pkgconf and Ninja installed.
Run from this directory, in a fresh build directory outside the checkout.

```sh
patchdir=$PWD
cd "$(mktemp -d)"
git clone --depth 1 --branch v0.16.0 https://github.com/hyprwm/aquamarine.git
cd aquamarine
test "$(git rev-parse HEAD)" = b77d67648336223a6c8fb88844ae316e7b72b574
git apply "$patchdir/0001-nested-wayland.patch"
CC=clang CXX=clang++ cmake -G Ninja -S . -B build -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_SHARED_LINKER_FLAGS=-Wl,-z,max-page-size=16384
ninja -C build -j4 aquamarine
strip --strip-unneeded build/libaquamarine.so.0.16.0
cp build/libaquamarine.so.0.16.0 "$patchdir/../../assets/guest-arm64/portal-aquamarine.so"
```

The first tablet build used GCC 16 with Clang for DRM.cpp after a GCC
compiler crash. Check the shared object's dependencies with `ldd -r` and
run `python scripts/check_elf_page_size.py assets` on the host. Recheck the
ABI and touch, keyboard and output behavior when updating the backend.
