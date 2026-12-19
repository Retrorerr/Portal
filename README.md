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
  <a href="docs/screenshots/portal-showcase.mp4?raw=true"><img src="docs/screenshots/portal-in-motion.webp" width="820" alt="Open Portal, drag an image from Android into Linux, then see it in Impress. Switch desktops and orbit a city in Blender." /></a><br />
  <a href="docs/screenshots/portal-showcase.mp4?raw=true"><strong>▶ Watch the full demo</strong></a> · 41 seconds · 60 fps<br />
  <sub>Blender on a OnePlus Pad 3 at 0:28, shown at real speed.</sub>
</p>

[Drag a photo](docs/user-guide.md#transferring-files) from Android into Linux and put it in a slide. Install your dev tools with `apt` or `pacman`.

<p align="center">
  <img src="src/android/res/drawable-nodpi/portal_app_firefox.png" width="32" alt="Firefox" title="Firefox" />&nbsp; &nbsp;
  <img src="src/android/res/drawable-nodpi/portal_app_libreoffice.png" width="32" alt="LibreOffice" title="LibreOffice" />&nbsp; &nbsp;
  <img src="src/android/res/drawable-nodpi/portal_app_krita.png" width="32" alt="Krita" title="Krita" />&nbsp; &nbsp;
  <img src="src/android/res/drawable-nodpi/portal_app_inkscape.png" width="32" alt="Inkscape" title="Inkscape" />&nbsp; &nbsp;
  <img src="src/android/res/drawable-nodpi/portal_app_vlc.png" width="32" alt="VLC" title="VLC" />&nbsp; &nbsp;
  <img src="src/android/res/drawable-nodpi/portal_app_konsole.png" width="32" alt="Konsole" title="Konsole" />&nbsp; &nbsp;
  <img src="src/android/res/drawable-nodpi/portal_app_steam.png" width="32" alt="Steam" title="Steam" />
</p>

Choose apps during setup or add them later in [Workspace settings → Apps](docs/user-guide.md#updates-and-optional-apps).

## Pick a desktop

| [KDE Plasma](docs/screenshots/plasma-desktop.webp) | [Caelestia](docs/screenshots/caelestia-desktop.webp) | [Omarchy](docs/screenshots/omarchy-desktop.webp) |
| :---: | :---: | :---: |
| ![Dolphin on KDE Plasma](docs/screenshots/plasma-desktop.webp) | ![Caelestia dashboard on Arch](docs/screenshots/caelestia-desktop.webp) | ![Tiled terminals on Omarchy](docs/screenshots/omarchy-desktop.webp) |

Keep Debian for work and try Omarchy with Hyprland in a separate [workspace](docs/user-guide.md#workspaces). Each has its own files, apps and settings. One runs at a time.

ARM64 apps run natively and can use the [Adreno GPU](docs/user-guide.md#display-and-input) on supported Snapdragon devices.

## Steam on the TV. Your phone is the controller.

<p align="center">
  <img src="docs/screenshots/monitor-controller.webp" width="540" alt="Steam Big Picture on an external display with Portal’s gamepad on the phone" />
</p>

Choose a screen in **Portal settings → External display**. Use your phone as a gamepad, touchpad or keyboard. [Compatible games](docs/user-guide.md#games) keep running while you switch back to Android.

## Get started

| Your Android 8+ device | Desktop options |
| --- | --- |
| ARM64 with Snapdragon and Adreno | Debian, [Arch Linux ARM](docs/user-guide.md#arch-linux-workspaces) or [Omarchy](docs/user-guide.md#omarchy-workspaces) |
| Other ARM64 devices | Debian with slower software rendering |

[Install the APK](https://github.com/Retrorerr/Portal/releases/latest/download/Portal.apk), choose your apps and tap **Begin Install**. Swipe up when it’s ready.

Allow **6 GB for Debian** or **8.4 GB for Omarchy**, plus room for apps. Arch and Omarchy are experimental.

Linux apps [share Portal’s Android permissions](docs/user-guide.md#isolation-and-permissions). **Back up before uninstalling.** Removing Portal deletes every workspace.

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
