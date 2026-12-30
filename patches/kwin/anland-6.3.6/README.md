# Anland libkwin (KWin 6.3.6 + Anland backend + Portal patches)

`assets/kwin-anland-arm64/libkwin.so.6.3.6` is the KWin library Portal uses
for Anland GPU sessions. It is built from source by
`.github/workflows/kwin-anland-arm64.yml`, which runs `build.sh` in this
directory inside Debian 13 (trixie) on a native ARM64 runner.

## Source

| Input | Pin |
| --- | --- |
| Debian KWin 6.3.6 | `kwin_6.3.6.orig.tar.xz`, SHA-256 `27f2205f06d58f1d1f480d2a94ae24022c2f95b9c1fdc5a549f8e143713fce12` |
| lfdevs Debian packaging with the Anland backend | [lfdevs/kwin](https://github.com/lfdevs/kwin) tag `anland-5.13-debian-4_6.3.6-95`, commit `beea4c3d22f08100b1b3acda1bd502e87bb1a347` |
| Portal patches | `0001-*.patch` to `0026-*.patch` here, appended to the lfdevs quilt series |

The lfdevs tag is the source of the `kwin` 4:6.3.6-95 packages installed in
Portal's guest (lfdevs/anland-termux release 5.13.3, pinned in
`scripts/build_debian_rootfs.py`), so the library differs from the guest's own
`libkwin.so.6.3.6` only by Portal's patches:

* `0001` honours `ANLAND_DISABLE_AUDIO` (backport of upstream Anland 9f3ae3c).
  Portal sets it because audio goes through its own PipeWire/AAudio bridge;
  without it KWin creates an `anland-speaker` sink that nothing plays, which
  WirePlumber can choose as the default sink.
* `0002` adds the Portal Touchpad: finger-source smooth scrolling
  (`INPUT_TYPE_POINTER_AXIS_FINGER` 13, `INPUT_TYPE_POINTER_AXIS_STOP` 14,
  wire-identical to `src/android/anland/protocol.rs`) with NaturalScroll and
  ScrollFactor from `kcminputrc` group `Libinput/0/0/Portal Touchpad`, exported
  over D-Bus so Plasma's touchpad settings can change them.
* `0003` adds the Portal Stylus, a zwp_tablet_v2 tool with pressure, tilt,
  hover distance and the eraser (`INPUT_TYPE_TABLET_TOOL_AXES` 15,
  `INPUT_TYPE_TABLET_TOOL` 16).
* `0004` fixes the touchpad: the cursor landed a motion step ahead of the
  host's, finger scrolling was output-scale times too fast, and X11 windows
  get momentum after the fingers lift (X11 has no axis-stop, so they cannot
  scroll kinetically themselves).
* `0005` adds touchpad pinch gestures (`INPUT_TYPE_POINTER_PINCH` 17).
* `0006` asks the consumer for Android pointer capture while a client holds
  a zwp_locked_pointer_v1 lock (`OUTPUT_TYPE_SET_CONSUMER_VAR` 3 with
  `CONSUMER_VAR_CAPTURE_MOUSE` 1, as in upstream Anland), so games get raw
  relative mouse motion that does not stop at the screen edges.
* `0007` closes X11 popup menus on presses outside Xwayland. An X client's
  pointer grab only sees input on Xwayland surfaces, so a tap on the panel,
  the desktop or a Wayland app left menus such as Steam's tray menu open.
  While an override-redirect menu is mapped and an X client holds a pointer
  grab, KWin delivers such a press to Xwayland as a click at the same
  position and swallows it, as an X server grab would.
* `0008` composites as soon as the consumer selects a buffer, instead of
  about a vblank later by the RenderLoop's own prediction (two when selects
  came close together, dropping a frame). It drops the full-output catch-up
  repaint that, once anything changed, made every later frame repaint the
  whole output: a frame with nothing to repaint is reported to the consumer
  as skipped (`REFRESH_DONE_SKIPPED`), which keeps presenting its last
  buffer. Input events carry the time Android sampled them
  (`INPUT_TYPE_EVENT_TIME` 18) instead of the time KWin read them, and the
  X11 touchpad fling steps once per output frame instead of on an 8 ms timer.
* `0009` reads all input the consumer has written before handling a select.
  The input socket and the buffer-ready eventfd are separate notifiers, so a
  select dispatched first sent the frame's frame callbacks ahead of that
  vsync's touch events: clients that sample input at their frame callback
  (Qt Quick, Gecko) showed no motion for one frame and double the next.
* `0010` stops KWin from repainting the output when nothing changed. The
  scene layer's repaint request was cleared only together with a repaint
  region it never has, so after the first repaint every frame request
  rendered: each touch made the consumer present about 180 identical frames.
  A frame that only serves a frame callback is now reported as skipped.
* `0011` flushes input to clients as soon as it is applied, so it does not
  leave in the same write as the frame callbacks of the composite that
  follows. Qt dispatches frame callbacks on a separate thread and often drew
  a frame before handling the touch that came with it.
* `0012` lets the consumer choose the output transform. With the display a
  quarter turn from the panel (a tablet in portrait), Portal allocates the
  buffers in the panel's orientation and KWin renders rotated into them, so
  Android's display controller scans them out instead of SurfaceFlinger
  rotating every frame on the GPU. The transform arrives right after a
  buffer set and is applied with the buffer size as one output change.
* `0013` applies a client's dma-buf commit at once when
  `ANLAND_SKIP_IMPLICIT_SYNC_WAIT=1` (Portal sets it) instead of polling the
  buffer until the client's GPU finishes: EGL implicit sync already makes the
  composite wait for that rendering on the GPU, so the consumer hears of the
  damage a client frame earlier. Damage already pending for a surface is not
  propagated again. Backport of lfdevs/kwin 4:6.3.6-96 (upstream Anland
  a6c4291).
* `0014` keeps a graphics flight recorder: a ring of the last 8192 surface
  commits (whether the client's GPU had finished the buffer, whether KWin
  waited for it, the damage) and output frames (the output buffer the
  consumer selected, the region repainted into it, the new damage, and any
  applied buffer still unfinished when the frame began). It is written to
  `/var/lib/localdesktop/session/gfx` when `/tmp/portal-gfx-dump` appears
  (Portal asks for it on Report, before every diagnostics export, and from
  `<files>/gfx-snapshot`), and by itself when the per-buffer wait is in place
  and a frame begins on an unfinished buffer. Portal's own frame ring
  (`src/android/anland/flight.rs`) uses the same clock.
* `0015` skips `beginFrame()`/`paintPass()`/`endFrame()` in
  `WaylandCompositor::composite()` when `surfaceDamage` is empty (a client
  asked only for a frame callback), avoiding wasted full-output GPU renders
  into cancelled buffers and keeping each buffer's accumulated damage intact
  until a real frame paints; defers `resumeRendering()` on reconnect until the
  first `onBufferReady()` so KWin never composites before a buffer is selected;
  and fences any skipped GPU writes (`set_skipped_render_fence()`) as defense
  in depth.
* `0016` caches and throttles Dual Kawase blur on tiled GPUs: restricts
  readbacks and shading to the padded blur footprint, drops degenerate
  corner-mask specks, hoists `glBlitFramebuffer(GL_NEAREST)` across coalesced
  dirty rects, paces continuous below-window re-blurs to ~20 Hz with a settle
  repaint, and preserves untouched cached blur across panel/drawer resizes.
* `0017` sends `wl_buffer.release` for a wl_shm buffer as soon as the
  OpenGL renderer has copied it into a texture, as Mutter and Weston do,
  instead of when the client commits its next buffer. GTK 3 keeps one staging
  buffer and, while the last one is still held, allocated, page-faulted and
  backfilled a new window-sized buffer on every frame (about half of a 21 ms
  scroll frame on the Pad 3). The early release only happens when the
  surface's current state and the uploaded pixmap hold the last references
  (no unapplied commit, explicit-sync release point, previous pixmap, scanout
  or screencast), and the later release on the last unref is then skipped
  until the client commits the buffer again; 1×1 buffers are never released
  early.
* `0018` starts an X11 `_NET_WM_MOVERESIZE` that a touch drives (no pointer
  button held) at the touch point KWin tracks, as `xdg_toplevel.move` does,
  instead of at the client's `x_root`/`y_root`. Chromium, and so every
  Electron app, sends a touch's position as the window origin in pixels plus
  the touch offset in its own scaled units: on the Pad 3 at scale 2.75 a
  220 px title-bar drag made the window jump about 950 px when it began.
* `0019` looks for a new consumer every 4 ms for the first second after the
  old one went, and every 200 ms after that. Turning the screen replaces the
  consumer within milliseconds, and the desktop stood still for the 200 ms
  until KWin first looked.
* `0020` stops KWin crashing when it exits while an app owns the clipboard:
  the last clients go after `waylandServer()` has become null, and the
  clipboard bridge asked it for the seat.
* `0021` to `0026` make a frame cheaper. On an Adreno 840 a scrolled file
  manager frame went from about nine render passes to one, and KWin from
  17% to about 7% of a core (with Mesa patches `0020` and `0021`):
  * `0021` creates fences only where someone waits for them;
  * `0022` tells apps to draw their next frame before KWin paints, not after;
  * `0023` rounds damage to the pixels it really covers, so a maximized window
    no longer redraws the panel below it with every frame;
  * `0024` keeps the rendered cursor until its image changes;
  * `0025` recolors the background behind menus and panels in place instead of
    copying it;
  * `0026` replaces damage of more than 16 rectangles by its bounding box.

The library is linked without `-Bsymbolic`, as Debian builds it, which
`assets/guest-arm64/anland-damage.c` relies on to interpose KWin's repaint
calls.

## Building

CI builds on every change to this directory and uploads an artifact with the
stripped library, the exact patched source tree
(`kwin-anland-6.3.6-portal-source.tar.xz`, the GPL corresponding source) and
`SHA256SUMS`. Run the workflow manually with `baseline` to build the lfdevs
source without Portal's patches for comparison.

To build elsewhere, run as root in a Debian 13 ARM64 environment:

```sh
patches/kwin/anland-6.3.6/build.sh . out
```

## Updating the APK

Copy the artifact's `libkwin.so.6.3.6`, `kwin_wayland` (which statically
links built-in effects such as `blur`) and `SHA256SUMS` to
`assets/kwin-anland-arm64/`, always all three from the same build.
`kwin_wayland` allocates objects of classes that live in the library, such as
`AnlandBackend`: with a library that added a field, an older program allocated
too little and KWin corrupted its heap at every start. `tests/kwin_pair.rs`
checks both files against `SHA256SUMS`. Portal
syncs both on every launch to `/usr/local/lib/portal-anland/`
(`sync_kwin_anland_overlay` in `src/android/proot/setup.rs`); the KWin wrapper
puts that directory first on `LD_LIBRARY_PATH` and launches its `kwin_wayland`
for Anland sessions only. QPainter sessions keep using `assets/kwin-debian-arm64`.

To move to a newer lfdevs release, update the tag and commit in `build.sh`,
rebase the Portal patches onto it, and rebuild.
