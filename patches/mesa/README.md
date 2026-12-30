# Portal's graphics driver

Debian, Flatpak apps, Arch and Omarchy all use one driver: the Mesa tag in
`source.env` with the patches in `series/`. A fix goes into `series/` once and
reaches every system.

    source.env + series/
          |  build-source.sh
    portal-mesa-<version>.tar.xz
          |-- build-debian.sh ---- Debian: OpenGL, Vulkan, video decoding
          |-- build-flatpak.sh --- Flatpak apps, one build per runtime
          `-- ArchPortal --------- Arch package `mesa`; Omarchy unpacks the same one

`.github/workflows/graphics-driver.yml` runs all of it. A driver version is the
Mesa version and a date, such as `27.0.0-20261223`; `glxinfo` shows the same
version on every system (`27.0.0-portal20261223`).

## Release a driver

1. Change `series/` or `source.env`, and move the date in `DRIVER_VERSION`.
2. Push. The workflow builds Debian, the Flatpak runtimes and Arch.
3. Run the **Graphics driver** workflow with *publish* on. Nothing is published
   unless all of them built. Nobody receives it yet.
4. Test it on a device.
5. `scripts/graphics_driver.py pin <version>` makes new Debian installs use it,
   `scripts/graphics_driver.py vet <version>` approves it for installed copies.
   Commit and push both files.

`vet` is the one switch. It adds the version to `assets/update-policy.json` on
`main`, which everything follows:

| System | How it gets an approved driver |
|---|---|
| Debian | Portal checks every 30 minutes and offers it under Updates. A driver that can't draw a desktop is rolled back. |
| Arch | ArchPortal's hourly job builds the package, tests the install in a clean container and publishes it. It then shows under Updates. |
| Omarchy | Portal fetches the same package in the background. The next session starts with it. |
| Flatpak apps | The installed driver names the Flatpak builds that belong to it. The next session start installs them. |

To stop a bad driver, add its version to `blocked` in the same file. Debian
copies that already have it keep it until a newer one is approved.

`scripts/graphics_driver.py status` prints what each system gets now.

## Staying current with Mesa

The workflow looks for a newer upstream tag every day. It builds a new one with
Portal's patches and opens one issue with the result. To take it, set
`MESA_TAG`, `MESA_COMMIT` and `DRIVER_VERSION` in `source.env`, fix or drop the
patches that no longer apply, and release as above.

## Patches

| Patch | Why |
|---|---|
| 0001 | KGSL attaches no fences to dma-bufs, so windows showed stale or torn frames. |
| 0002 | Buffers of merged submits were freed while the GPU still used them. |
| 0003 | KGSL waits take milliseconds, Mesa passed nanoseconds. |
| 0004 | A saved scissor lost its last row and column when windows shrank. |
| 0005 | EGL found no render device through Portal's DRM shim. |
| 0006 | Fast clears left coloured blocks on Adreno 8xx. |
| 0007 | The explicit-sync heuristic turned the waits of 0001 off. |
| 0008 | Two textures could share an id, which scrambled Firefox windows. |
| 0009 | Adreno 825 reports another chip id through KGSL. |
| 0010 | Games no longer hold up the compositor's frames. |
| 0011 | Hardware video decoding: H.264, HEVC and AV1 fixes for real streams. |
| 0012 | The driver also loads inside Flatpak sandboxes. |
| 0013 | The video driver also builds as one file, for Debian and Flatpak. |
| 0014 | Video decoding support turned off OpenGL 4.4 to 4.6 and a Vulkan extension for every app. |
| 0015 | Path fills could hang Adreno 8xx, which blanked windows of Chromium-based apps. |
| 0016 | Windows and the screen use compressed buffers (UBWC). Portal offers them to drivers from 20261225 on (`COMPRESSED_BUFFERS_SINCE`). |
| 0017 | WebGPU in Chromium browsers: Vulkan and OpenGL could not share semaphores or images. |
| 0018 | Video in Chromium browsers turned green with Vulkan: both planes of a video frame now share one buffer. |
| 0019 | Apps that went idle kept the graphics memory they had freed. They now give it back within a few seconds. |
| 0020 | The compositor made several fences per frame that nobody waited for, half of its CPU time. |
| 0021 | A fence took 370 µs of CPU time and every frame needs one. They now come from a KGSL timeline, 25 µs. |
| 0022 | Reading pixels back (screenshots, recording, X11 apps, browser canvases) went through uncached memory: 5 to 9 times faster now. |
| 0023 | Leftover debug switches walked the whole environment up to six times per draw. Each is now read once: a draw that switches textures costs half the CPU time. |

## Drivers from before this

Older drivers were built from separate sources. The app still pins these until
the first driver from this directory replaces them:

| File | Source |
|---|---|
| Debian OpenGL `26.3.0-20261222` | `patches/mesa/kgsl-layer-26.3.0` at tag `mesa-26.3.0-devel-portal-20261222` |
| Flatpak `flatpak-gl-portal-26.3.0-20261205` | the same directory at that tag, without 0010 |
| Vulkan `assets/mesa-turnip` | `assets/mesa-turnip/README.md`; patches at the same tag |
| Video `va-layer-r1-20261127b` | `patches/mesa/va-layer-r1` at the same tag |
