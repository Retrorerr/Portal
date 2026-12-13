# Portal architecture

Portal runs a Debian or Arch Linux ARM desktop under the Android app's identity. Android owns hardware and app lifecycle. The guest distribution supplies Plasma and the Linux applications. Guest identities and permissions are emulated by tawcroot within the app's Android permissions.

## Process model

```text
Android
└─ Portal package / GameActivity
   ├─ winit event loop
   ├─ Anland buffer consumer or Smithay compositor
   ├─ Compose setup and recovery screens
   ├─ Android integration bridges
   └─ guest engine (tawcroot)
      └─ Debian 13 or Arch Linux ARM guest
         ├─ KDE Plasma 6 / KWin
         ├─ PipeWire and Pulse compatibility
         └─ user applications
```

The Android process is the long-lived owner. Guest processes are supervised children, not independent services, and must tolerate Android pausing, resizing, recreating, or terminating the activity.

## Startup phases

### 1. Host initialization

`android_main` initializes logging, diagnostics, Android handles, the accessibility bridge, and the winit event loop. `PolarBearApp` then selects either setup or the desktop backend.

### 2. Runtime provisioning

The setup backend prepares a versioned Debian runtime in app-private storage. Stages are idempotent: completed work is recorded, and interrupted setup resumes from the next incomplete boundary.

Runtime images use A/B slots. A candidate slot can be assembled and validated without destroying the last known runtime. Switching the active-slot marker is the commit point.

### 3. Desktop launch

The launch worker refreshes Portal-owned assets and prepares the active desktop account immediately before starting Plasma. The guest runs under tawcroot after a kernel capability check. KWin serves the guest's Wayland clients. Xwayland supports older X11 applications.

A launch owns its workspace, its cancellation signal and its maintenance thread. Before switching, Portal checks for package work and requests [Plasma logout](https://github.com/KDE/plasma-workspace/blob/Plasma/6.3/startkde/plasma-shutdown/shutdown.cpp) on the running session bus. Applications can present save prompts. The host waits for the tracked launch to exit successfully before changing the active workspace. Surface loss alone leaves this session running.

## Rendering boundary

Android supplies the surface, size, rotation, density and refresh rate. The renderer policy in `src/core/renderer_policy.rs` uses the saved `renderer-mode` choice. Fresh installations on supported Qualcomm KGSL devices default to Anland. Debian also supports the software path. Arch requires acceleration.

- **Anland.** Guest KWin renders with Mesa into shared dma-bufs. The broker and Android consumer exchange buffers and synchronization fences, then present to the Android surface. The consumer tracks presentation for each surface generation and sends input to KWin. A buffer from an old generation cannot establish readiness after reattachment.
- **Smithay and QPainter.** KWin is a nested Wayland client. Smithay owns the outer globals, configure acknowledgements, input and presentation feedback. QPainter supplies shared-memory buffers which Portal uploads to GLES. The host checks the expected KWin client, configure, buffer and presentation before announcing readiness.

The host publishes window geometry, display profile and density to each workspace. The guest scale helper observes the enabled KWin output. Captured mouse motion uses the live scale when available and falls back to the active user's KWin configuration. Performance comparisons should identify the renderer that actually presented the frame and separate surface reattachment from cold login.

## Input and clipboard

Android input is normalized before it reaches Wayland:

- touch and pointer coordinates share the same display transform used by rendering;
- physical key events map to Linux input codes;
- Android IME commits are queued and delivered through the supported text-input path;
- attached keyboard, mouse, and touchpad state informs Plasma's tablet-mode policy;
- clipboard exchange accepts bounded text MIME types and suppresses echo loops.

The optional accessibility service exists because Android can consume hardware shortcuts before the activity receives them. It forwards key events; it does not inspect the Android window hierarchy.

## Audio and files

The guest exposes normal PipeWire/Pulse interfaces to Linux applications. Portal's native sink bridges the resulting stream to AAudio on Android.

The sink is a separate PipeWire client process and the graph's driver. The AAudio stream itself is opened by a thread in the app's own process (`backend/aaudio_player.rs`), because Android attributes a stream to the process that opened it: only then do per-app volume panels list Portal. The two are joined by a socket pair, the sink's standard input (`core/audio_link.rs`). One sink thread requests a graph cycle, waits for it, sends the result, and waits for the app's reply, which comes once AAudio's blocking write has taken it, so Android's playback rate paces the graph. Cycles are kept most of a quantum apart so clients can refill between them. The AAudio stream is an ordinary media stream (deep-buffer mixer, where device effects run, and an audio session announced to effect apps) unless `<APP_FILES>/audio-output` says `low-latency`. It is started only while the graph delivers audible samples and stopped after three seconds of silence; in between, a timer paces the graph so guest clocks keep running. The player reopens the stream itself when Android changes the route.

Android 8 and 8.1 use the base playback API. Media usage, content hints and effect sessions are enabled when the corresponding AAudio symbols are present.

The guest filesystem remains in app-private storage. Shared Android storage is mounted separately and only when the corresponding Android permission is granted.

## Failure and recovery

Every recovery path should preserve evidence and user data.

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
