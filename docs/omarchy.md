# Omarchy workspaces

Portal runs upstream Omarchy for ARM64 in a separate workspace with its
own root filesystem, home directory and pacman database. Hyprland drives
Portal's Anland output directly. This experimental desktop requires a
supported Adreno GPU.

The runtime is still a local test build. The checked-in manifest is a
placeholder until an ARM64 image is published and pinned.

## How the image is built

The image builder in [ArchPortal](https://github.com/Retrorerr/ArchPortal)
uses an aarch64 Arch Linux ARM container. The release workflow targets a
`runtime-omarchy-arm64-*` tag for `assets/omarchy-runtime.json`.

1. It reads Omarchy's channel templates (`default/pacman/aarch64/pacman-<channel>.conf`
   and `mirrorlist-<channel>`) and package lists (`install/omarchy-base.packages`,
   `install/omarchy-aarch64.packages`) from the channel's own `omarchy` and
   `omarchy-settings` packages.
2. It takes the ISO's root-image set (`builder/image.packages` in
   omacom-io/omarchy-iso, at a pinned commit) and runs every list through the
   ISO's own `filter_aarch64_packages`.
3. It runs `pacstrap -G -M` with Omarchy's pacman.conf, then, as the ISO's
   installer does in the target, `omarchy-apply-system --install-user desktop
   --first-install` and `omarchy-provision-user --first-install`.

## Differences from a laptop installation

| Area | How Portal handles it |
| --- | --- |
| Boot | Android supplies the kernel, firmware and bootloader. The guest omits Linux boot packages, including Limine and Plymouth. |
| Snapshots | The image builder masks `config/snapper.sh` during installation and omits Snapper. The guest lives in a directory on Android storage. Omarchy's snapshot command returns 127 when Snapper is absent, which the updater accepts. |
| Package downloads | Portal sets `DisableSandboxFilesystem` for kernels that lack Landlock. The download user, syscall filter and signature checks remain. Portal reapplies the setting at launch and through the `pre-refresh-pacman` hook. |
| Pacman keys | Setup creates and populates a keyring for each workspace. The image contains no shared master key. |
| Login | Portal loads the uwsm and environment.d settings and launches Hyprland through `start-hyprland`. Android owns PID 1. |
| User services | Portal's session-local `systemctl --user` reads user units and starts graphical services and XDG autostart entries. The UWSM app daemon handles application launches. The manager lacks cgroups, timers and socket activation. |
| Hardware services | Android manages networking, Bluetooth, power and the firewall. The corresponding Linux controls cannot configure the tablet. |
| Scheduling | With a realtime priority limit of zero, Portal answers RealtimeKit queries on the system bus and declines priority changes. The desktop portal can start without waiting for a privileged scheduling daemon. |
| Display | Portal loads a [private Aquamarine build](../patches/aquamarine/README.md) with Omarchy's patches and the Anland backend. Startup checks the installed library's exported interface and virtual table sizes before starting Hyprland. |
| GPU | Setup fetches KGSL Mesa, Turnip and Xwayland from ArchPortal's `[portal]` repository into `/usr/local/lib/portal/gpu`. The workspace keeps Omarchy's own packages and repository configuration. |
| Desktop settings | Portal applies the setup scale and Android rotation in `portal-omarchy.lua`, then loads the user's original `~/.config/hypr/hyprland.lua`. |
| Account | The default account is `desktop` with UID 1000, an empty password and passwordless sudo. Use Android's screen lock to protect the device. |
| Updates | Omarchy packages are outside Portal's Updates list. The upstream command is `omarchy update`. Full updates and channel switching still need verification. |

## Device checks

Tested with the local Omarchy 4.6.1 image on a OnePlus Pad 3.

| Area | Result |
| --- | --- |
| Setup and startup | Resumed an interrupted installation, reached the desktop and relaunched it. Hyprland reported 3392×2400 at 144 Hz and the selected 2.625 scale. |
| Desktop | The bar and dock rendered. Touch opened the menu and launched the terminal. The shell answered IPC and the notification server responded. |
| Package management | Synced all four stable repositories in an isolated database. No migrations were pending. The stock `fakeroot` needs System V IPC, so `checkupdates` fails on this kernel. |
| Graphics | GTK 3 and 4 opened on Wayland. SDL reported the Adreno 830 renderer. A repeat SDL probe timed out over ADB, then both reruns passed on the same APK. |
| Input | Super+Space opened the menu from Portal's desktop keyboard. Android intercepted a simulated hardware Super+Space. Physical keyboard, pen and pointer grabs still need testing on this image. |
| Audio | PipeWire reported the Portal output and microphone. Playback and recording still need verification. |
| Desktop portals | The settings service responded and the file chooser returned a successful selection. Android denied the FUSE document mount, so sandboxed file sharing remains unresolved. |
| Lock and suspend | Automatic locking before suspend needs logind support. Manual unlocking still needs verification. |
