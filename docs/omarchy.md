# Omarchy workspaces

Portal runs upstream Omarchy for ARM64 in a separate workspace with its
own root filesystem, home directory and pacman database. Hyprland drives
Portal's Anland output directly. This experimental desktop requires a
supported Adreno GPU.

The runtime image is published on ArchPortal's releases page and pinned in
`assets/omarchy-runtime.json`.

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
| Boot | Android supplies the kernel, firmware and bootloader. The guest has no Linux boot partition. Omarchy can suggest a reboot because its package manager does not own the running Android kernel. Accept it to load the updated desktop: **Reboot** ends the session and Portal starts it again. **Shut down** and **Log out** close Portal. |
| Snapshots | The image builder masks `config/snapper.sh` during installation and omits Snapper. The guest lives in a directory on Android storage. Omarchy's snapshot command returns 127 when Snapper is absent, which the updater accepts. |
| Package downloads | Portal sets `DisableSandboxFilesystem` for kernels that lack Landlock. The download user, syscall filter and signature checks remain. Portal reapplies the setting at launch and through the `pre-refresh-pacman` hook. |
| Pacman keys | Setup creates and populates a keyring for each workspace. The image contains no shared master key. |
| Login | Portal loads the uwsm and environment.d settings and launches Hyprland through `start-hyprland`. Android owns PID 1. |
| User services | `systemctl --user` is Portal's stand-in for a systemd user manager. It reads the user units, starts what is enabled with the desktop, supervises services and starts XDG autostart entries. PipeWire, WirePlumber and the session bus run outside it, so it reports them as running and ignores requests to start or restart them. Services ignore SIGPIPE unless a unit sets `IgnoreSIGPIPE=no`, and so does the desktop, as under systemd. The UWSM app daemon handles application launches. Socket and path activation and cgroup limits are missing. |
| Timers | Timer units and `systemd-run --user --on-active` or `--on-calendar` work, so `omarchy reminder` does too. A timer made with `systemd-run` lasts until the session ends, as on a laptop. It keeps counting while the tablet sleeps, and one that came due during sleep fires when Android next lets the desktop run. |
| System services | `sudo systemctl` starts, stops, restarts and shows services from the distribution's own units, such as `sshd`. `sudo systemctl enable` also starts the service with the desktop. A service that a package enabled by itself does not start until you enable it this way. Android runs the network, Bluetooth, firewall, power and clock, and Portal runs the system bus and login service, so those services say so instead of starting. A privileged `daemon-reload` refreshes D-Bus service activation, and Portal creates the runtime lock directory from the distribution's tmpfiles rules. |
| Clock | Android sets the clock. `timedatectl set-timezone` keeps a zone for this workspace. To follow Android's zone again, delete `/var/lib/localdesktop/timezone` and restart Portal. |
| Sleep | Portal bridges sleep and idle block descriptors to Android's display flag. With a guest password, a screen-off broadcast gives delay clients up to five seconds to finish. Android can still suspend the device. |
| Hardware services | Android manages networking, Bluetooth, power and the firewall. The desktop shows Android's network and battery, but its controls cannot change them. Android keeps the name of a Wi-Fi network from apps, so it appears as Wi-Fi. Brightness is the exception: the desktop's control sets the brightness of the tablet while Portal is in front, until Android's slider moves. |
| Scheduling | With a realtime priority limit of zero, Portal answers RealtimeKit queries on the system bus and declines priority changes. The desktop portal can start without waiting for a privileged scheduling daemon. |
| Display | Portal loads a [private Aquamarine build](../patches/aquamarine/README.md) with Omarchy's patches and the Anland backend. Startup checks the installed library's exported interface and virtual table sizes before starting Hyprland. |
| Android runtime | Setup fetches KGSL Mesa, Turnip, Xwayland and the TCP build of `fakeroot` from ArchPortal's `[portal]` repository into `/usr/local/lib/portal/gpu`. A library they need in a newer version than Omarchy has comes from its signed Arch Linux ARM package and is kept in the same place. This provides package-build IPC on kernels without System V message queues. The workspace keeps Omarchy's own packages and repository configuration. |
| Desktop settings | Portal applies the setup scale and Android rotation in `portal-omarchy.lua`, then loads the user's original `~/.config/hypr/hyprland.lua`. |
| Account | The default account is `desktop` with UID 1000, an empty password and passwordless sudo. Use Android's screen lock to protect the device. |
| Updates | Use `omarchy update` inside the desktop. Omarchy packages are outside Portal's Updates list. After 40 seconds of a working session Portal keeps a copy of Hyprland and its libraries in `~/.local/state/portal/hyprland` (about 115 MB). If an upgraded Hyprland fails Portal's check or closes while starting, the next start uses that copy and leaves the packages as they are. |

## Screen locking

Use Android's device lock by default. To let the tablet time out while
the desktop is visible, enable **Use Android screen timeout** in Portal
settings. For a passwordless account Portal
leaves wake locking to Android and sets Omarchy's stock idle lock timeout
to zero. The screensaver and custom timeouts are preserved. **Set a guest
password before choosing Lock or enabling an idle timeout.** Omarchy's
lock screen requires nonempty input even on a passwordless account.

To opt in, open a terminal in the workspace and run `sudo passwd "$USER"`.
Enter the new Linux password twice at the prompts. This leaves your Android
PIN and Portal's sudo policy unchanged. Save your work and try
`omarchy system lock` to confirm that you can unlock with that password.
Android screen-off events now request guest sleep preparation as well.
For timed guest locking, set `idle.lock` in `~/.config/omarchy/shell.json`
to a positive number of seconds and restart the workspace. The upstream
default is 300. Set it back to zero before removing a guest password.

## Device checks

Tested with the local Omarchy 4.6.1 image on a OnePlus Pad 3.

| Area | Result |
| --- | --- |
| Setup and startup | A new workspace resumed a wireless transfer at 921 MiB and completed setup in 5 min 24 s. Hyprland reported 3392×2400 at 144 Hz. Tested Compact at 2.23333 and Balanced at 2.625. |
| Desktop | The bar and dock rendered. Touch opened the menu and launched the terminal. The shell answered IPC and the notification server responded. |
| Package management | `omarchy update -y` completed on stable. `checkupdates` refreshed the databases and `makepkg` built a local package with root-owned files. |
| Channels | A separate workspace switched from stable to rc, edge and back to stable. The edge transaction upgraded 133 packages. After the return all 866 original package versions matched, with four additional packages left by upstream. Two were outside the stable repositories. Hyprland and theme checksums matched. |
| Graphics | GTK 3, GTK 4 and SDL each passed warmup and repeat runs on the stable desktop after the edge round trip. |
| Input | Super+Space opened the menu from Portal's desktop keyboard. Android intercepted a simulated hardware Super+Space. Physical keyboard, pen and pointer grabs still need testing on this image. |
| Audio | A 660 Hz tone passed through the PipeWire output monitor. Physical speaker output and microphone recording remain unverified. |
| Desktop portals | The settings service responded and the file chooser returned a successful selection. Android denied the FUSE document mount, so sandboxed file sharing remains unresolved. |
| Lock and suspend | The shell reported a secure manual lock and unlocked through PAM with a temporary guest password. The sleep monitor stayed active. Android's keep-screen-on flag followed the lifetime of an inhibitor. |

With Portal Debug open, run the following command on the host.

```sh
python scripts/check_omarchy_session.py --serial <adb-serial> --channel stable --online
```

Replace `<adb-serial>` with your device serial. This checks the running
desktop, system and session services, package trust, package database and
migration queue. Omit `--online` to skip refreshing the separate
`checkupdates` database. Run this after restarting the workspace to catch
failures hidden by processes still using the previous libraries.
