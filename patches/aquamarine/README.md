# Direct Anland output for Hyprland on Arch Linux ARM

Portal loads a private Aquamarine 0.16.0 (SONAME 15) in the Arch and
Omarchy Hyprland sessions. With `AQ_ANLAND=1` the non-DRM backend slot connects to Portal's
Anland broker directly. There is no parent Wayland compositor. The output
swapchain follows Android's selected buffer and reports its actual age.
The host receives a render fence or a skipped-frame notification for each
selection. Portrait pre-rotation (`INPUT_TYPE_DISPLAY_TRANSFORM`) is applied
as a Hyprland monitor transform so SurfaceFlinger scans buffers out directly,
pointer locks request Android pointer capture, and stylus input maps to
Aquamarine tablet tools. The broker replaces buffers and input descriptors
together when the surface changes.

Build against Omarchy's Aquamarine recipe. Its splash adoption patch adds
a virtual method to IOutput without changing the SONAME. A plain upstream
build crashes when Hyprland checks the startup hold. The session preflight
checks exported Aquamarine symbols and vtable sizes. Changes to layout or
method order still need a manual review when updating the package.

Rebuild inside an Omarchy ARM64 workspace with the matching Hyprland,
hyprutils, libinput, libdisplay-info, seatd, Mesa, wayland-protocols,
hyprwayland-scanner, git, patch, GCC, Clang, CMake, pkgconf and Ninja installed.
Run from this directory, in a fresh build directory outside the checkout.

```sh
patchdir=$PWD
set -eu
cd "$(mktemp -d)"
git clone https://github.com/omacom/omarchy-pkgs.git
git -C omarchy-pkgs checkout --detach 33365975f06b99c2ed9bb00b70700d0aae179e12
git clone --depth 1 --branch v0.16.0 https://github.com/hyprwm/aquamarine.git
cd aquamarine
test "$(git rev-parse HEAD)" = b77d67648336223a6c8fb88844ae316e7b72b574
for p in 0001-drm-re-read-possible-CRTCs-when-rescanning-connectors.patch \
    0004-drm-reconnect-an-output-whose-connector-gained-modes.patch \
    aq-ctm-none-is-identity.patch aq-splash-adopt.patch aq-hdr-none-stays-none.patch \
    drm-skip-modifiers-already-in-the-plane-format-list.patch \
    aquamarine-0001-gbm-egl-fallback.patch; do
    patch -Np1 --fuzz=0 -i "../omarchy-pkgs/pkgbuilds/aquamarine/$p"
done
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

## Display library

This Aquamarine build needs `libdisplay-info.so.3`. Arch's newer
`libdisplay-info.so.4` has a different ABI. Portal installs the matching
library and its MIT license alongside its backend in the private Anland
directory. The system library stays under pacman control.

To reproduce the asset from the signed Arch Linux ARM package, verify its
signature and run the following from the Portal checkout.

```sh
pkg=libdisplay-info-0.3.0-1-aarch64.pkg.tar.xz
echo "73af5a8923b764610ed281c3d1529c73bfeb40dcb3a4015a1e36ef4fc1ba7e5d  $pkg" | sha256sum -c -
tar -xOf "$pkg" usr/lib/libdisplay-info.so.0.3.0 > assets/guest-arm64/portal-libdisplay-info.so
tar -xOf "$pkg" usr/share/licenses/libdisplay-info/LICENSE > patches/aquamarine/libdisplay-info.LICENSE
python3 scripts/check_elf_page_size.py assets/guest-arm64/portal-libdisplay-info.so
```
