<h1 align="center">
  <img src="assets/portal-icon.svg" width="48" align="middle" alt="" />
  Portal
</h1>

<p align="center">
  <strong>A full Linux desktop on Android.</strong><br />
  Runs on your device. No root or PC needed.
</p>

<p align="center">
  <a href="https://github.com/Retrorerr/Portal/releases/latest/download/Portal.apk"><img src="assets/download-portal.svg" width="216" alt="Download Portal APK" /></a><br />
  <sub>Android 8+ · ARM64 · Snapdragon recommended</sub>
</p>

<p align="center">
  <a href="docs/screenshots/portal-showcase.mp4?raw=true" title="Watch the full-size demo"><img src="docs/screenshots/portal-in-motion.webp" width="820" alt="Watch Portal in action, from dragging an Android image into Linux to orbiting a city in Blender" /></a>
</p>

<p align="center">
  <img src="src/android/res/drawable-nodpi/portal_app_firefox.png" width="32" alt="Firefox" title="Firefox" />&nbsp; &nbsp;
  <img src="src/android/res/drawable-nodpi/portal_app_libreoffice.png" width="32" alt="LibreOffice" title="LibreOffice" />&nbsp; &nbsp;
  <img src="src/android/res/drawable-nodpi/portal_app_krita.png" width="32" alt="Krita" title="Krita" />&nbsp; &nbsp;
  <img src="src/android/res/drawable-nodpi/portal_app_inkscape.png" width="32" alt="Inkscape" title="Inkscape" />&nbsp; &nbsp;
  <img src="src/android/res/drawable-nodpi/portal_app_vlc.png" width="32" alt="VLC" title="VLC" />&nbsp; &nbsp;
  <img src="src/android/res/drawable-nodpi/portal_app_konsole.png" width="32" alt="Konsole" title="Konsole" />&nbsp; &nbsp;
  <img src="src/android/res/drawable-nodpi/portal_app_steam.png" width="32" alt="Steam" title="Steam" />
</p>

## Get started

[Install the APK](https://github.com/Retrorerr/Portal/releases/latest/download/Portal.apk), choose your apps and tap **Begin Install**. Swipe up when it’s ready.

Add more apps anytime in [Workspace settings → Apps](docs/user-guide.md#updates-and-optional-apps).

Linux apps [share Portal’s Android permissions](docs/user-guide.md#isolation-and-permissions). **Back up before uninstalling.** Removing Portal deletes every workspace.

## Why it feels native

On Snapdragon, Portal approaches the theoretical limit for smoothness and efficiency. Linux apps run directly on the processor, and the GPU draws the desktop straight into Android’s own screen buffers at up to 144 Hz. That’s the path native Android apps take to the screen, and Portal can match their efficiency. It’s all a single app, with no virtual machine.

<details>
<summary><strong>Under the hood</strong> · graphics, video and system calls</summary>

- **Zero-copy display:** KWin and Hyprland render into dma-bufs from Android’s buffer queue. Each finished frame goes to SurfaceFlinger with its GPU fence, so the CPU never copies pixels.
- **Patched Mesa driver:** freedreno and Turnip talk to Adreno through Android’s KGSL kernel driver. Compressed buffers (UBWC) cut memory traffic by 72% in a fullscreen WebGL test, and missed refreshes fell from 6.5% to 0.4%.
- **Frame pacing:** frames are timed from GPU completion and the display’s vsync. Frames where nothing changed are skipped.
- **Hardware video:** Linux apps use VA-API as usual, and Portal passes the work to Android’s MediaCodec. H.264, HEVC, VP9 and AV1 work where the chip supports them.
- **System calls without ptrace:** tawcroot traps the calls it needs to translate with seccomp and handles them inside the calling process. PRoot has to switch to a separate tracer process for each one.

<sub>UBWC figures: OnePlus Pad 3 at 144 Hz, Portal with and without compressed buffers.</sub>

</details>

## Pick a desktop

<p align="center">
  <a href="docs/screenshots/plasma-desktop.webp"><img src="docs/screenshots/plasma-desktop.webp" width="32%" alt="Dolphin on KDE Plasma" /></a>
  <a href="docs/screenshots/caelestia-desktop.webp"><img src="docs/screenshots/caelestia-desktop.webp" width="32%" alt="Caelestia on Arch Linux ARM" /></a>
  <a href="docs/screenshots/omarchy-desktop.webp"><img src="docs/screenshots/omarchy-desktop.webp" width="32%" alt="Tiled terminals on Omarchy" /></a>
</p>

| | Desktop | Space, plus apps | Works on |
| --- | --- | --- | --- |
| **Debian 13** | KDE Plasma | 6 GB | Any ARM64 device. [Snapdragon gets GPU rendering](docs/user-guide.md#display-and-input) |
| **Arch Linux ARM** · experimental | Plasma, Hyprland, Caelestia and more, or just a terminal | 1 to 5.5 GB | Snapdragon with Adreno graphics |
| **Omarchy** · experimental | Hyprland | 8.4 GB | Snapdragon with Adreno graphics |

<details>
<summary><strong>Debian 13</strong> · KDE Plasma</summary>

1. Choose **Debian** during setup and pick your apps.
2. Open the launcher at the bottom left. Use **Dolphin** for files and **Discover** to install software.
3. [Drag a file from Android](docs/user-guide.md#transferring-files) into Portal. It lands in **Downloads**.

[Install software with apt or Flatpak](docs/user-guide.md#installing-software)

</details>

<details>
<summary><strong>Arch Linux ARM</strong> · Plasma, Caelestia and more</summary>

1. Choose **Arch Linux ARM** during setup and preview the desktop shells.
2. To switch shells later, tap the gear beside your workspace and open **Shell**.
3. Open a terminal and run `sudo pacman -Syu htop` to update Arch and install a system monitor. Run `htop` to open it.

[Arch setup and the AUR](docs/user-guide.md#arch-linux-workspaces)

</details>

<details>
<summary><strong>Omarchy</strong> · Hyprland</summary>

1. Choose **Omarchy** during setup.
2. On a keyboard, press **Super + Space** for the menu, **Super + Enter** for a terminal or **Super + K** for shortcuts.
3. Open two apps to see them tile side by side. Run `omarchy update` in the terminal to update the system.

[Using Omarchy on Android](docs/user-guide.md#omarchy-workspaces)

</details>

Try another distro in [Workspaces → New workspace](docs/user-guide.md#workspaces). Each keeps its own apps, files and settings. One runs at a time.

## Plug into a monitor or TV

<p align="center">
  <img src="docs/screenshots/monitor-touchpad.webp" width="820" alt="A trip-planning board on a monitor, controlled from a phone: a finger drags a photo into place, a pinch zooms in, and the phone’s keyboard adds an item to a list" />
</p>

Connect a monitor or TV, then pick it in **Portal settings → External display**. Linux moves to the big screen and your phone or tablet becomes the controls.

<details>
<summary><strong>Fills the monitor</strong> · no phone-shaped mirroring</summary>

- The desktop uses the monitor’s own resolution and aspect ratio, so a 16:9 screen gets a 16:9 desktop.
- This works even on phones that normally only mirror. On a OnePlus 15, OxygenOS repeats the phone’s tall screen on the monitor, but Portal fills it. You don’t need Android’s desktop mode.
- Your device needs video output over USB-C, or a wireless display that Android offers to apps as a separate screen.

</details>

<details>
<summary><strong>Your phone is the controls</strong> · touchpad, keyboard and gamepad</summary>

- **Touchpad:** move with one finger, tap to click, and tap then hold to drag. Use two fingers to scroll, pinch or right-click.
- **Keyboard:** opens over the touchpad when you select a text field.
- **Controller:** turns the screen sideways into a full gamepad for [compatible games](docs/user-guide.md#games).
- **Your own gear:** a connected mouse and keyboard control the desktop too.

<p align="center">
  <img src="docs/screenshots/monitor-controller.webp" width="540" alt="Steam Big Picture on an external display with Portal’s gamepad on the phone" />
</p>

</details>

<details>
<summary><strong>Keep using Android</strong> · two screens at once</summary>

- Leave Portal and Linux stays on the monitor while you use Android apps on your device.
- Tap the floating button to control the desktop again. **Return** brings it back to your device.
- On Android 14 and later, turn on Portal’s accessibility service to use Android by touch while your mouse and keyboard control Linux.

</details>

[More about external displays](docs/user-guide.md#external-display)

## More

[Guide](docs/user-guide.md) · [Releases](https://github.com/Retrorerr/Portal/releases/latest) · [Report a bug](https://github.com/Retrorerr/Portal/issues/new/choose) · [Architecture](docs/architecture.md)

<details>
<summary><strong>Build Portal</strong></summary>

With Rust, the Android SDK and NDK installed, run these commands from the repository root.

```bash
cargo install --path patches/xbuild/xbuild --force
scripts/build_android_variants.sh
```

On Windows, use `scripts/build_android_variants.ps1`. Sign the release APK (`app.polarbear.portal`) before installing it. Portal Debug (`app.polarbear`) installs alongside it with separate data.

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Build status](https://github.com/Retrorerr/Portal/actions/workflows/build.yml)

</details>

<details>
<summary><strong>Credits and license</strong></summary>

Portal is maintained by @Retrorerr. I use AI tools to help write, review, and test code, and I’m responsible for what ships.

Portal is a fork of [Local Desktop](https://github.com/localdesktop/localdesktop.github.io), and its history and [GPL-3.0 license](LICENSE) are kept intact. The GPU path builds on [lfdevs' Anland](https://github.com/lfdevs/anland-termux) KWin work and Mesa's freedreno and Turnip drivers. Hardware video builds on lfdevs' [termux-va](https://github.com/lfdevs/termux-va) and [Mesa for Android containers](https://github.com/lfdevs/mesa-for-android-container), and termux-va's daemon derives from [droidspaces-media-decode](https://github.com/Re-s/droidspaces-media-decode).

The Blender demo orbits [Littlest Tokyo](https://sketchfab.com/3d-models/littlest-tokyo-94b24a60dc1b48248de50bf087c0f042) by [Glen Fox](https://sketchfab.com/glenatron), licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). The [Three.js copy](https://github.com/mrdoob/three.js/blob/dev/examples/models/gltf/LittlestTokyo.glb) was converted to a static scene with simplified materials and a new camera path.

App names and logos shown in Portal (Firefox, LibreOffice, ChatGPT, Claude and others) belong to their owners. Portal only uses them to show which apps it installs and isn't affiliated with any of them. Icon sources and licenses are in [third_party/app-icons](third_party/app-icons/README.md).

</details>
