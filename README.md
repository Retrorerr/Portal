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
  <a href="docs/screenshots/portal-showcase.mp4?raw=true"><img src="docs/screenshots/portal-in-motion.webp" width="820" alt="Drag a file from Android into KDE Plasma, explore Caelestia, then switch Hyprland workspaces from tiled terminals to a live graphics demo" /></a><br />
  <a href="docs/screenshots/portal-showcase.mp4?raw=true"><strong>▶ Watch the demo</strong></a> · 30 seconds at 60 fps
</p>

- **[Drag a photo](docs/user-guide.md#transferring-files) from Android into Linux.** It lands in Downloads.
- **Build on your tablet.** Install tools with `apt` or `pacman`, then compile and run your code.
- **Keep Debian 13 and KDE Plasma for work.** Try [Omarchy with Hyprland](docs/user-guide.md#omarchy-workspaces) or [Arch Linux ARM](docs/user-guide.md#arch-linux-workspaces) in a separate [workspace](docs/user-guide.md#workspaces).

## Steam on the TV. Your phone is the controller.

<p align="center">
  <img src="docs/screenshots/monitor-controller.webp" width="580" alt="Steam Big Picture on an external display with Portal’s gamepad on the phone" />
</p>

Choose a monitor or TV in **Portal settings → External display**. Use your phone as a gamepad, touchpad or keyboard. Switch back to Android to reply to a message while Linux stays on the big screen.

On supported Snapdragon devices, Linux uses the Adreno GPU and [hardware video decoding](docs/user-guide.md#display-and-input). [Steam](docs/user-guide.md#games) can run compatible x86 Linux games through Box64 and Windows games through Proton.

## Get started

[Install the APK](https://github.com/Retrorerr/Portal/releases/latest/download/Portal.apk), pick your desktop and apps, then tap **Begin Install**. When setup finishes, swipe up.

Allow about **6 GB free for Debian** or **8.4 GB for Omarchy**, plus room for your apps. Omarchy and Arch are experimental and require Snapdragon. On other chips, Debian uses slower software rendering.

Linux apps [share Portal’s Android permissions](docs/user-guide.md#isolation-and-permissions). **Uninstalling Portal deletes every workspace**, so back up your files first.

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

App names and logos shown in Portal (Firefox, LibreOffice, ChatGPT, Claude and others) belong to their owners. Portal only uses them to show which apps it installs and isn't affiliated with any of them. Icon sources and licenses are in [third_party/app-icons](third_party/app-icons/README.md).

</details>
