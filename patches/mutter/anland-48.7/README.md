# Anland Mutter (Mutter 48.7 + Anland backend + Portal patches)

GNOME's compositor for Debian workspaces, drawing straight into Portal's
display buffers. `.github/workflows/mutter-anland-arm64.yml` runs `build.sh` in
this directory inside Debian 13 (trixie) on a native ARM64 runner.

## Source

| Input | Pin |
| --- | --- |
| Mutter 48.7 with Debian's packaging and the Anland backend | [lfdevs/mutter](https://github.com/lfdevs/mutter) tag `anland-5.13-debian-48.7-91`, commit `543cedba4129f9ecaf3ab605f981cd6993fdd57d` |
| Portal patches | `0001-*.patch` to `0004-*.patch` here, appended to its quilt series |

* `0001` paints when the display asks for a frame, and only when and where
  something changed. An idle desktop draws nothing. Takes compressed (UBWC)
  buffers and never blocks the compositor on the consumer.
* `0002` keeps one scale for an output that changes size with the window, so
  turning the device or resizing Portal leaves the interface size alone.
* `0003` lets virtual input devices send pen and pinch events.
* `0004` handles Portal's touchpad scrolling, pinch, pen and event times, asks
  for Android's pointer capture while a client locks the pointer, and starts at
  the scale in `ANLAND_SCALE`.

## Libraries

`libmutter-16`, `libmutter-clutter-16`, `libmutter-cogl-16` and
`libmutter-mtk-16` belong together; never mix builds. gnome-shell finds them
by absolute path through its typelibs, so they have to be bound over Debian's
own files. `LD_LIBRARY_PATH` would load both copies and crash.

Mutter does not draw into pre-rotated buffers: the host must hand it buffers
the size of the window.
