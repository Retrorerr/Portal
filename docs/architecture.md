# Portal architecture

Portal runs a Debian, Arch Linux ARM or Omarchy desktop under the Android app's identity. Android owns hardware and app lifecycle. The guest distribution supplies the desktop (Plasma, or Hyprland with a shell) and the Linux applications. Guest identities and permissions are emulated by tawcroot within the app's Android permissions.

## Process model

```text
Android
└─ Portal package / GameActivity
   ├─ winit event loop
   ├─ Anland buffer consumer or Smithay compositor
   ├─ Compose setup and recovery screens
   ├─ Android integration bridges
   └─ guest engine (tawcroot)
      └─ Debian 13, Arch Linux ARM or Omarchy guest
         ├─ KDE Plasma 6 / KWin, or Hyprland and a shell
         ├─ Portal's system and session services on D-Bus
         ├─ PipeWire and Pulse compatibility
         └─ user applications
```

The Android process is the long-lived owner. Guest processes are supervised children, not independent services, and must tolerate Android pausing, resizing, recreating, or terminating the activity.

## Startup phases

### 1. Host initialization

`android_main` initializes logging, diagnostics, Android handles, the accessibility bridge, and the winit event loop. `PolarBearApp` then selects either setup or the desktop backend.

### 2. Runtime provisioning

The setup backend prepares a versioned runtime in app-private storage. Stages are idempotent: completed work is recorded, and interrupted setup resumes from the next incomplete boundary.

Runtime images use A/B slots. A candidate slot can be assembled and validated without destroying the last known runtime. Switching the active-slot marker is the commit point.

### 3. Desktop launch

The launch worker refreshes Portal-owned assets and prepares the active desktop account immediately before starting Plasma. The guest runs under tawcroot after a kernel capability check. KWin serves the guest's Wayland clients. Xwayland supports older X11 applications.

A launch owns its workspace, its cancellation signal and its maintenance thread. Before switching, Portal checks for package work and requests [Plasma logout](https://github.com/KDE/plasma-workspace/blob/Plasma/6.3/startkde/plasma-shutdown/shutdown.cpp) on the running session bus. Applications can present save prompts. The host waits for the tracked launch to exit successfully before changing the active workspace. Surface loss alone leaves this session running.

Android spreads the short programs of a script over idle cores whose clocks never rise. tawcroot (`lane.c`) starts programs that run one after another on one fast core and gives every program its full core mask back before it runs. Work in parallel, such as `make -j`, is left to the kernel.

Android offers no `binfmt_misc`, so tawcroot does its job for x86: `execve` of an x86-64 or i386 program starts Box64 with the program's path in front of its arguments (`foreign_elf.c`). Each launch keeps Portal's Box64 current in `/usr/local/lib/portal/box64` (`core/box64.rs`), beside the x86 libraries that have no ARM counterpart. Box64 calls the workspace's own ARM libraries where it knows them. For any other library a program is linked to and that is missing, it runs `fetch-library`, which takes it from a Debian package listed with its SHA-256 in the APK and stores it in the user's home folder.

A setup error keeps its cause: `core/setup_failure.rs` turns the error itself, and only failing that its text, into the advice the setup screen shows. Being offline is waited out; a full disk is reported with the space needed.

## Code layout

- `src/core/` holds everything that doesn't need Android: provisioning, distributions, setup plans, update sources, input policies, parsers. Host tests cover it.
- `src/android/guest/` prepares and starts the guest. `setup.rs` orders the stages; `setup_control.rs` pauses and cancels them and paces the progress bar; `session_files.rs`, `overlays.rs` and `assets.rs` refresh Portal's own files at every start; `launch.rs` runs the desktop. The app installer is `optional_apps.rs`, with one module for each source: `steam.rs`, `arch_aur.rs`, `arch_mirrors.rs`, `arch_modules.rs`, `arch_shell_switch.rs`.
- `src/android/anland/` presents the desktop. `consumer.rs` is the render loop; `pacer.rs` decides which vsync a frame lands on, `vsync.rs` is the display's clock, `wake.rs` starts an idle loop, `ubwc.rs` chooses compressed buffers and `sys.rs` holds the file-descriptor plumbing.
- `src/android/kotlin/` is the Android interface. Kotlin and Rust call each other by name; `tests/test_jni_surface.py` compares both sides.

Portal's files in the guest go through `GuestAssets`, which writes a file only when it changed, replaces it in one step and reports every failure together. Threads that wait for a change use `core::signal::Signal` or a directory watch, so an idle desktop has no timers of Portal's running.

## Rendering boundary

Android supplies the surface, size, rotation, density and refresh rate. The renderer policy in `src/core/renderer_policy.rs` uses the saved `renderer-mode` choice. Fresh installations on supported Qualcomm KGSL devices default to Anland. Debian also supports the software path. Arch requires acceleration.

When the screen turns, Android keeps a picture of the old screen until every window has drawn at its new size, then turns and fades it into the new one. `DesktopTurn.kt` answers for the desktop (`surfaceRedrawNeededAsync`): once a frame rendered for the turned window is up and shows no more black than the old picture did, or after 0.7 s. KWin looks for the turned window's buffers every 4 ms for the first second after it lost the old ones, so the wait is short.

- **Anland.** Guest KWin renders with Mesa into shared dma-bufs. The broker and Android consumer exchange buffers and synchronization fences, then present to the Android surface. The consumer tracks presentation for each surface generation and sends input to KWin. A buffer from an old generation cannot establish readiness after reattachment.
- **Smithay and QPainter.** KWin is a nested Wayland client. Smithay owns the outer globals, configure acknowledgements, input and presentation feedback. QPainter supplies shared-memory buffers which Portal uploads to GLES. The host checks the expected KWin client, configure, buffer and presentation before announcing readiness.

The host publishes window geometry, display profile and density to each workspace. The guest scale helper observes the enabled KWin output. Captured mouse motion uses the live scale when available and falls back to the active user's KWin configuration. Performance comparisons should identify the renderer that actually presented the frame and separate surface reattachment from cold login.

## Input and clipboard

Android input is normalized before it reaches Wayland:

- touch and pointer coordinates share the same display transform used by rendering;
- physical key events map to Linux input codes;
- Android IME commits are queued and delivered through the supported text-input path;
- attached keyboard, mouse, and touchpad state and touch pointer mode inform Plasma's tablet-mode policy;
- clipboard exchange accepts bounded text MIME types and suppresses echo loops.

### Touchpads

How a touchpad feels is one small model, `core/touchpad.rs`, in millimetres of finger travel and points of screen, 1512 of them along the desktop's longer side as on a MacBook. Its host tests are in `tests/touchpad.rs`.

| Path | Fingers read by | Pointer | Scrolling |
| --- | --- | --- | --- |
| A touchpad on the desktop's own screen, or through the accessibility service | Android | Android's speed setting | the model's axis lock and momentum |
| A captured touchpad, touch pointer, the touchpad page | `TouchpadGestures.kt` | the model's curve | the model's curve, axis lock and momentum |
| A game with the pointer locked | either | raw travel | no momentum |

- **Pointer.** The gain rises with the finger's speed along macOS's own curve at its default setting. Speed is the net travel over the last 24 ms, so jitter is not speed, and every stroke starts at the slowest gain. Nothing is rounded.
- **Fingers.** A gesture starts where it passed its threshold, not with a jump over it. A finger that rolls as it lifts puts the pointer back where it rested. A finger that rests while another one moves is a thumb, and while a button is held a second finger drags.
- **Scrolling** passes through `android/app/touchpad_scroll.rs` for both renderers. It keeps to one axis unless the fingers clearly go diagonally. After the lift Portal keeps sending finger scroll once per display frame, slowing by Apple's 0.998 per millisecond, and ends the scroll only when it has come to rest. Apps see one long scroll, so toolkits without momentum have it and the others don't add their own. A finger, a click, a key or pointer movement stops it, and a tap that stops a moving page is not a click too. A sideways scroll ends with the lift, because browsers go back or forward when it ends, and so does one with Ctrl, Alt or Super held.

Android hands out hover motion once per frame by default; `PortalActivity` asks for a touchpad's at once, which takes about 8 ms off the pointer's delay. Mice are left as they were.

Trackpads are not captured to apply the model to all of them: capture takes the mouse too, along with Android's own gestures and the way back out of the window.

The optional accessibility service exists because Android can consume hardware shortcuts before the activity receives them. It forwards key events; it does not inspect the Android window hierarchy.

## Audio and files

The guest exposes normal PipeWire/Pulse interfaces to Linux applications. Portal's native sink bridges the resulting stream to AAudio on Android.

The sink is a separate PipeWire client process and the graph's driver. The AAudio stream itself is opened by a thread in the app's own process (`backend/aaudio_player.rs`), because Android attributes a stream to the process that opened it: only then do per-app volume panels list Portal. The two are joined by a socket pair, the sink's standard input (`core/audio_link.rs`). One sink thread requests a graph cycle, waits for it, sends the result, and waits for the app's reply, which comes once AAudio's blocking write has taken it, so Android's playback rate paces the graph. Cycles are kept most of a quantum apart so clients can refill between them. The AAudio stream is an ordinary media stream (deep-buffer mixer, where device effects run, and an audio session announced to effect apps) unless `<APP_FILES>/audio-output` says `low-latency`. It is started only while the graph delivers audible samples and stopped after three seconds of silence; in between, a timer paces the graph so guest clocks keep running. The player reopens the stream itself when Android changes the route.

Android 8 and 8.1 use the base playback API. Media usage, content hints and effect sessions are enabled when the corresponding AAudio symbols are present.

The guest filesystem remains in app-private storage. Shared Android storage is mounted separately and only when the corresponding Android permission is granted.

## Hardware and desktop services

Linux desktops expect system services that need root, systemd or device access. Portal answers the same D-Bus interfaces with what Android knows, so the desktop's own settings, applets and apps work unchanged.

`portal-bus.py` hosts them, one small module each: those of the system bus together in one process, those of the session bus when something asks for them.

| Interface | Backed by |
| --- | --- |
| UPower | Android's battery and charger |
| NetworkManager | Android's active network (read-only) |
| UDisks2 | drives Android has mounted, shown under `/run/media` |
| login1, timedate1 | Portal's session, Android's clock and time zone |
| Notifications, media controls | Android notifications and media session |
| Screen inhibition | Android's keep-awake flag |
| Documents portal | files handed to Flatpak apps |
| CUPS printer | Android's print dialog |

`systemctl` is a small unit and timer runner of Portal's. `hostname1` and `locale1` are systemd's own daemons, started on demand. The computer name is Portal's (`core/machine_name.rs`), and tawcroot answers `uname` with it.

Android readings reach the guest as small files under `/run/portal`, replaced in one step and watched by the service that needs them. Requests go the other way through a watched folder. Nothing in this path gives a guest process more access than the app already has.

## One app as an Android app

A Linux app can have its own icon and its own card among Android's recent apps. There is still one Linux session and one surface; the card in front has it.

- **The card** is an `AppWindowActivity`, one task for each app. `AppWindows` gives the window that is in use the desktop: `PortalActivity.hostDesktop` moves the whole view tree, surface and overlays included, into it. The game activity stays where it was, and native code sees one surface go and another one come, as when Portal leaves the screen and returns. The surface is made only after the window it left has drawn once without it: at that frame Android's `SurfaceView` hides whatever surface the view has, and in split screen the new one stayed black. Keys, touches, focus and pointer capture of a card are passed on to `PortalActivity`. A window without the desktop shows its last picture (`DesktopCover`).
- **The guest side** is `portal-app-windows.py`. On KWin it loads a script that raises the app's windows above the panels, gives them the whole screen and tells them they are maximized, since a browser hides its tabs in fullscreen. Hyprland has that as a window state. Earlier geometry is kept, and restored when the desktop itself is asked for. Which app a window belongs to comes from its names, then from the `.desktop` file its process was launched from. A desktop's default browser can be a launcher that passes the link on and ends. Its card is then replaced by the one of the app that got the link: the app whose window opens, or, when none does because the browser was open already, the one that is set for web pages.
- **Only apps on the home screen** get a card. A link or file for any other app, and any other app that comes forward in a card, opens as an ordinary window with Portal in front. Apps, and desktops that reopen the last windows, remember sizes, so one that was alone may get the whole screen again when it opens in the desktop. KWin has its maximized state to restore; on Hyprland the guest makes such a window smaller (`Hyprland.make_fit`).
- **When the two sides disagree.** What a window shows follows from messages between Android and the guest, and one may get lost or come at a bad moment. While the window in front still covers the desktop, `AppWindows` asks the guest every 1.2 seconds how things stand and does what the answer calls for. After five questions without an answer the cover is lifted. New states should be ones the guest can repeat (`AppWindows.last` in `portal-app-windows.py`), not events that count only once.
- **The list of apps** comes from GIO in the guest (`portal-app-catalog.py`), with icons as PNGs. Android keeps it for each workspace, so icons, links and files work before Linux runs.
- **A start from an icon** shows the app's splash at once and starts `PortalActivity` behind it. Portal has its own card there too, since Android ends a task that is hidden from the recent apps as soon as another one is used. When the last app is closed and Portal was never opened, the session ends after two minutes.
- **Links, email addresses and files** come in through activities without a window of their own (`OpenWithLinux`). Each is enabled only while the workspace has an app for it. Files are copied into the guest's Downloads folder over the desktop bridge.

## In the background

A foreground service (`SessionService`) keeps the session's process alive, but three things end it anyway:

- **Makers' limits.** OxygenOS looks at every app each two minutes and ends one in the background whose processes together stay above about 29 % of a 12 GB device's memory (4 GiB at most). An app that was above its limit on screen, which is a quarter higher, is ended at the first look after it left. It adds up anonymous, shared and graphics memory, and swapped-out memory counts in full, so moving a desktop into swap does not help.
- **Android 17's memory limiter**, where the maker turns it on. It counts everything the app ever allocated, including shared memory that no process maps, plus swap. Its limits for an app out of sight start at half of the device's memory.
- **A shortage of memory.** Android ends cached apps first, so a large hidden desktop costs the user their other apps before it is closed itself.

`android/utils/hibernate.rs` therefore puts the largest apps of a hidden desktop to sleep; `core/background_memory.rs` holds the rules and reads `/proc`:

- It looks after 15 seconds, or 5 when the desktop is above such a limit already, then every 30, and at once when the device gets short of memory.
- Idle apps sleep once the desktop and all graphics memory in use come to more than a quarter of the device's memory (3.5 GiB at most), and all of them when the device is short. No process may look up another's graphics memory, so the kernel's total (`GPUTotalUsed` and `IonTotalUsed` in `/proc/meminfo`) stands for it; a tenth of the memory does where the kernel does not tell. A sleeping app keeps its graphics memory. An app counts as working while any process below it does. Working apps are stopped only for a maker's limit; on Google's devices, which have none, they get three eighths of the memory. While music plays only idle apps sleep.
- An app sleeps as a whole, small processes included (`background_memory::app` tells which belong together): Steam's main process ends a page that has not answered for a minute. Parts of an app stay awake while it uses more than two cores, writes more than 256 KB a second, plays music, or another program works below it, such as a build in a terminal.
- What draws the desktop (`hibernate::spare`), the X server, traced processes, such as those under a debugger or Wine, and memory shared after a fork are left alone.

While the device is short of memory, large apps also get a higher `oom_score_adj` than the desktop, so that the kernel ends one of them first. Android's own low-memory killer goes by the whole app and does not look at it.

Every thread of the app is stopped with `ptrace`; its private memory is copied into a memfd that no process keeps mapped, and dropped from the app by a `madvise(MADV_DONTNEED)` that one of its own threads runs from the vDSO's `svc` instruction. Android compresses the memfd like other memory, but no more than leaves a quarter of the swap free: below a fifth Android starts to end apps. The memfd moves on to an unlinked file in Portal's own storage when the device is short of memory or swap, when Portal keeps more than three eighths of the memory in all, or after 10 minutes. For the sake of the storage that is limited to a sixteenth of its size a day, 24 GiB at most, and half of it is kept for when there is need (`background_memory::Wear`, kept in `<files>/hibernation-written`). It leaves 4 GiB free and is skipped on slow storage unless there is need. Reading it back is faster than decompressing swap.

When the desktop is back on screen, up to six threads return the pages to their addresses, and each app goes on as soon as its own are back. The apps that used the processor most before the desktop was left come first (`background_memory::Recent`). When that is expected to take 0.4 seconds or more, a plain veil with Portal's mark is already there when Android shows the window, over a blurred picture of the desktop taken on leaving. It fades once the apps that come first are awake (`DesktopSleep.kt`, `WakingVeil.kt`).

Hyprland opens an "application not responding" dialog for a window that leaves its pings unanswered. That check pauses from before the first app sleeps until all are awake (`guest/hyprland.rs`, `portal-hyprland-sleep.lua`).

All pages of an app are back before its threads go on. Interrupted system calls start over instead of reporting `EINTR`. The apps are bound to the thread that holds them (`PTRACE_O_EXITKILL`): without it their memory would be gone.

`<files>/hibernation` holds the user's choice: `off`, `memory` for no storage, or no file for both. `hibernate::figures` tells the session's notification and the settings what the desktop takes up, counting compressed memory as a third, and when sleeping apps go to storage. The app calls all this compressing.

`DesktopWake` holds a partial wake lock while there is a reason to work with the screen off: the user's setting, a Linux app that inhibits sleep, or music. `SessionEnds` reads Android's record of how the last process ended, and the Portal screen explains it when Android ended a running desktop.

## Snapshots and backups

`core/snapshots/` is the engine, `android/guest/snapshots.rs` decides when to use it, and `Snapshots.kt` with `setup/ReturnBackupsTab.kt` shows it. The engine knows nothing of Android, so `tests/snapshots.rs` covers all of it, killed restores included.

- **A snapshot** lists every file of the system and of the user's settings (`tree`). Contents are cut into pieces named by their hash and kept in packs of about 8 MB; a piece an earlier snapshot has is not stored again. The first one takes 10 to 20 seconds and about a quarter of the system's size, a later one one or two seconds. The layout on disk, and why it is safe to be killed at any point, is in the module's description.
- **Left out** are documents, caches, logs, tawcroot's running state and app folders above a limit (`tree::contents_of`, `app_folder_limit`). A restore does not touch what a snapshot left out.
- **Fingerprint.** `Snapshot::system` is equal for the same programs and configuration, whatever happened to state and times. It tells whether a new snapshot is worth taking, which snapshots are of a system that worked, and whether an update can be to blame for a broken desktop.
- **Restoring** first unpacks and checks all it needs, then stops at nothing: `snapshots/restoring` names the snapshot until it is done, and a start of Portal that finds it finishes first.
- **A desktop that does not start** arrives in `handle_session_failure`. `policy::Recovery` is the plan, kept in `recovery.json` across restarts: start it again as it is; go back to the last different system, or with the same system to the settings it last worked with; go back to when it surely worked, settings included; then leave it to the user on the recovery screen. A desktop that ran for a minute works. When Portal itself crashed or a new graphics driver is on trial, their own guards act instead.
- **Before a change.** Whatever changes the guest's system calls `snapshots::before_change` while the session is stopped. A new kind of update has to do the same.
- **A backup** (`archive`) is a `.tar.zst` stream of the whole workspace with `portal-backup.json` in front, written to a document the user picked. The desktop may stay open: what changes meanwhile is added again, and `portal-removed` at the end lists what was deleted. A backup may come from anyone, so unpacking writes only into folders it made itself. Restoring one unpacks into `workspaces/.deleting-incoming`, which any start of Portal clears, and `workspaces::adopt` makes it a workspace in one step once it is complete.

A change to either format needs a new number (`FORMAT` in `store` and `archive`). Backups of older formats have to stay readable; snapshots of an unknown one are ignored.

## Failure and recovery

Every recovery path should preserve evidence and user data.

- a desktop that stopped starting goes back to a snapshot by itself (see [Snapshots and backups](#snapshots-and-backups));
- setup failures remain on the local progress UI and can export diagnostics;
- early Plasma failures enter a graphical native-Wayland recovery session;
- host and guest logs rotate within bounded storage;
- diagnostics include Portal-owned state and exclude unrelated personal files;
- uninstalling the Android package is not a recovery step because it removes app-private guest data.

## Compatibility boundaries

The visible daily-use product is Portal. Release builds use package
`app.polarbear.portal` and app-private storage below that package. Portal Debug
retains the historical `app.polarbear` identifier and its existing data so both
variants can be installed, launched and updated independently. Each variant
therefore provisions its own Debian runtime and cannot accidentally launch the
other variant's half-installed state.

The following guest and native identifiers remain stable because Debian setup
and native loading depend on them:

- crate and native-library name `localdesktop`;
- guest paths under `/etc/localdesktop`;
- selected asset and artifact basenames.

Changing one of these requires an explicit migration and upgrade test, not a cosmetic rename.
