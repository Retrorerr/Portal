# Hyprland pointer grabs

Hyprland 0.57.2 gates an implicit pointer grab on the keyboard-focused
surface being mapped. When a workspace has no windows, a non-interactive
layer can receive the press and then lose the pointer as soon as it moves
outside the layer. Check the mapped state of the pointer target instead.
This keeps the normal drag-and-drop, hard-input and unmap paths intact.
Refresh the target on final release and hit-test again before the next
implicit grab. Send updated local coordinates even when the same layer
stays under a stationary pointer as its geometry changes.

Portal selects the private build via `start-hyprland --path` only for
the matching Arch Linux ARM 0.57.2-4 executable. The launcher checks its
SHA-256 and the private build's dynamic dependencies. The pacman files
remain intact. Retest the distribution compositor on upgrade and retire
the overlay once it handles this grab correctly.

## Rebuild

Use an Arch ARM environment with the matching Hyprland dependencies,
hyprland-protocols, wayland-protocols, hyprwayland-scanner, Clang, LLD,
CMake, Ninja, Git, curl, binutils and pkgconf. Start in this directory.

```bash
set -eu
patchdir=$PWD
cd "$(mktemp -d)"
export GIT_COMMIT_HASH=11cbc6c577b84ffb1edf4df3fc5b6128c3ae6947
export GIT_TAG=v0.57.2 GIT_BRANCH=v0.57.2 GIT_COMMITS=8015 GIT_DIRTY=dirty
export GIT_COMMIT_MESSAGE='0.57.2 with Portal input fixes'
export GIT_COMMIT_DATE='Mon Nov 9 11:05:46 2026'
curl -fsSL "https://codeload.github.com/hyprwm/Hyprland/tar.gz/$GIT_COMMIT_HASH" -o source.tgz
curl -fsSL https://codeload.github.com/canihavesomecoffee/udis86/tar.gz/5336633af70f3917760a6d441ff02d93477b0c86 -o udis.tgz
curl -fsSL https://codeload.github.com/stephenberry/glaze/tar.gz/refs/tags/v7.2.0 -o glaze.tgz
sha256sum -c <<'HASHES'
645d6def782975b8d99c3400e3b72576e084dcc33d0458a4a17f3fe536340d9e  source.tgz
2f459fafa19535ef1be417bf7614e4f92475e5787d7ba76df20287cc29d1b5a9  udis.tgz
17dba19ae63ae48f94994f00d49d5cb3c8f1306db1046c534c4828662490b7d4  glaze.tgz
HASHES
tar xf source.tgz
cd "Hyprland-$GIT_COMMIT_HASH"
mkdir -p glaze subprojects/udis86
tar xf ../udis.tgz --strip-components=1 -C subprojects/udis86
tar xf ../glaze.tgz --strip-components=1 -C glaze
git apply "$patchdir/0001-pointer-grab.patch"
git apply "$patchdir/0002-refresh-pointer-focus.patch"
CC=clang CXX=clang++ cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_CXX_SCAN_FOR_MODULES=OFF -DCMAKE_INSTALL_PREFIX=/usr \
    -DCMAKE_EXE_LINKER_FLAGS="-fuse-ld=lld -Wl,-z,max-page-size=16384" \
    -DFETCHCONTENT_SOURCE_DIR_GLAZE="$PWD/glaze" -DNO_HYPRPM=ON
ninja -C build -j4 Hyprland
strip --strip-unneeded build/Hyprland
cp build/Hyprland "$patchdir/../../assets/guest-arm64/portal-hyprland"
```

Keep the Hyprland, udis86 and Glaze notices in `LICENSE`. Check the
assets with `python scripts/check_elf_page_size.py assets`.

## Regression check

On an empty workspace, confirm `hyprctl activewindow` reports no window.
Move the bar to the right with `omarchy bar position right`. Press empty
bar space and drag to the top middle. Verify `omarchy bar position`
returns `top` and `hyprctl layers` shows a horizontal bar. Drag to each
side and back, starting the next drag exactly where the last one ended.
Repeat with a focused window. Also test a selection dragged outside a
window and confirm subsequent motion reaches the new target after release.
