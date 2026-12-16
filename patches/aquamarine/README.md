# Direct Anland output for Hyprland on Arch Linux ARM

Portal loads a private Aquamarine 0.16.0 (SONAME 15) in the Omarchy
session. With `AQ_ANLAND=1` the non-DRM backend slot connects to Portal's
Anland broker directly. There is no parent Wayland compositor. The output
swapchain follows Android's selected buffer and reports its actual age.
The host receives a render fence or a skipped-frame notification for each
selection. Portrait pre-rotation (`INPUT_TYPE_DISPLAY_TRANSFORM`) is applied
as a Hyprland monitor transform so SurfaceFlinger scans buffers out directly,
pointer locks request Android pointer capture, and stylus input maps to
Aquamarine tablet tools. The broker replaces buffers and input descriptors
together when the surface changes.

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
git apply "$patchdir/0001-anland.patch"
cp "$patchdir/Anland.cpp" src/backend/
CC=clang CXX=clang++ cmake -G Ninja -S . -B build -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_SHARED_LINKER_FLAGS=-Wl,-z,max-page-size=16384
ninja -C build -j4 aquamarine
strip --strip-unneeded build/libaquamarine.so.0.16.0
cp build/libaquamarine.so.0.16.0 "$patchdir/../../assets/guest-arm64/portal-aquamarine.so"
```

Check the shared object's dependencies with `ldd -r` and run
`python scripts/check_elf_page_size.py assets` on the host. Recheck the
ABI, touch, keyboard, output and surface replacement when updating the
backend. Keep the wire format in sync with `src/android/anland/protocol.rs`.
