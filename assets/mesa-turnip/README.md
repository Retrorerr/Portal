# Patched turnip

Only for graphics drivers older than the ones built from `patches/mesa`, which
bring their own Vulkan driver. The patches below are in the tag
`mesa-26.3.0-devel-portal-20261222`.

`libvulkan_freedreno.so` replaces the pinned lfdevs layer's turnip
(`mesa-26.3.0-devel-20260824`) with a newer one: lfdevs
`dev/adreno-main` 71160a88 (2026-10-08: KGSL Present wait-fence and native
BO fixes, A850) merged with upstream Mesa main 1f495287 (2026-10-12).

Upstream main brings the KGSL fixes Portal used to carry or lacked:
e984ef29 (fence polls sent WAITTIMESTAMP with timeout 0, which KGSL treats
as "wait forever", so wgpu/VKD3D-Proton polls blocked until the GPU idled)
and 1da50a1b (a submit waiting on both a timestamp and a sync file
converted the wrong one and crashed; Cemu, RPCS3, Dolphin).

Source:

    git fetch https://github.com/lfdevs/mesa-for-android-container 71160a888e198d11befe5f782cb007a5017ff503
    git checkout FETCH_HEAD
    git fetch https://gitlab.freedesktop.org/mesa/mesa.git 1f4952878d78caba95afcb4efa1a1dfaf4fbc692
    git merge -X theirs FETCH_HEAD     # then `git rm` .github/workflows/macos.yml
    git apply patches/mesa/lfdevs-71160a88-up-1f495287/0001-merge-resolution.patch
    git apply patches/mesa/lfdevs-71160a88-up-1f495287/0002-freedreno-fix-Adreno-825-tile-alignment-and-VPC-cache.patch

The patch keeps lfdevs' KGSL dma-buf/ION fallback (adapted to upstream's
new `tu_bo_init_dmabuf` signature), both new pipe context params, lfdevs'
extra A732 ids, and drops `magic_regs` from lfdevs-only GPU entries
(removed upstream). It also adds a WSI flag, `x11.xwayland_wait_for_fences`,
that Turnip sets on KGSL: Mesa presents to Xwayland without waiting for the
image's rendering and relies on dma-buf implicit fences, which KGSL never
attaches, so Xwayland could copy an image mid-render and show its previous
contents (games "jumping back" a frame). Turnip also creates its KGSL
contexts at priority 12 (`TU_KGSL_PRIORITY` overrides): freedreno GL never
sets one, so KWin/Xwayland run at KGSL's default 8 and a busy game used to
stall every compositor frame (Overview froze at ~1 fps behind Trackmania).

0002 is the KGSL Mesa layer's 0009: upstream 1f495287 has no Adreno 825
entry, so the merged tree kept lfdevs' copy of the six-CCU Adreno 830
tile alignment (96), which shifts 16x8 strips along every GMEM bin edge on
Snapdragon 8s Gen 4. It aligns tiles to 64 and uses the medium VPC caches.

Verify with `vulkaninfo --summary`: driverInfo
`Mesa 26.3.0-devel (git-5a064937ea)`, apiVersion 1.4.363.

Build (cross, Debian trixie amd64 -> arm64; the cross file also needs
`nm = 'aarch64-linux-gnu-nm'`):

    meson setup build --cross-file cross-arm64.ini --buildtype=release -Db_ndebug=true \
      -Dvulkan-drivers=freedreno -Dfreedreno-kmds=kgsl -Dgallium-drivers=freedreno \
      -Dplatforms=x11,wayland -Dopengl=false -Dgles1=disabled -Dgles2=disabled \
      -Degl=disabled -Dglx=disabled -Dgbm=disabled -Dllvm=disabled -Dvideo-codecs= \
      -Dtools= -Dvulkan-layers= -Dbuild-tests=false
    ninja -C build src/freedreno/vulkan/libvulkan_freedreno.so
    aarch64-linux-gnu-strip build/src/freedreno/vulkan/libvulkan_freedreno.so

Keep `-Dgallium-drivers=freedreno` even though only turnip is shipped: a
turnip-only KGSL build sets `system_has_kms_drm = false`, which compiles out
the X11 DRI3/Present WSI (`HAVE_X11_DRM`). X11 Vulkan clients (Proton/DXVK
games) then present by `xcb_put_image` of every frame, which tears and
stutters under Xwayland. Check with `nm -D` that the library imports
`xcb_dri3_*` and `xcb_present_*`.

Leave `libdisplay-info-dev` and `libelf-dev` out of the build container:
meson picks them up on its own, and the library then needs
`libdisplay-info.so.2`, which not every guest has. `readelf -d` should
list 19 NEEDED entries.
