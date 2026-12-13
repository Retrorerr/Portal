# Portal on OnePlus Pad 3 · 144 Hz architecture audit

**Implementation follow-up** — [Debug 3.2 engineering results and reproduction](engineering.md) supersede the installed-build baseline below. See also [the ChatGPT drag fix and real application trials](engineering.md#real-applications-on-debian-and-the-chatgpt-drag-fix). The original audit is preserved here for comparison.

**12–13 December 2026 · Android 17 · Portal Debug 3.1.1 · Arch Plasma 6.8.4 · Adreno 830**

**Keep KWin, KGSL and tawcroot. Redesign how Portal schedules a frame, knows what input it contains and learns when Android displayed it.** The Pad already sustained 143.76 desktop presentations/s for almost three minutes in a two-client test. With the same display mode, an interior window drag produced 97–98/s. Reducing raw drawing cost alone is unlikely to close that gap. Prioritize the age of a visible change and the consistency of motion.

This is a measured audit and a test harness. No rendering policy, guest binary or user setting was changed. The local source was `a28d817` plus working changes. The installed Dec 7 APK predates some of that work and its tawcroot binary differs. Source conclusions and installed-build measurements are separated throughout. All tests used the visible Debug desktop. The latest checkout was not installed. No numerical input-to-photon ceiling has been established.

| Read next | Contents |
|---|---|
| [Input to scanout](pipeline.md) | Exact code path, KWin geometry, synthetic feedback, input batching, cursor and touch, findings 1–4 |
| [Graphics and synchronization](graphics.md) | Shared buffers, bandwidth, UBWC, GL/Vulkan fences, direct presentation, Smithay, findings 5–10 |
| [Execution and applications](runtime.md) | IPC, idle work, tawcroot, scheduling, Qt, video, compatibility and thermals, findings 11–18 |
| [Measurement protocol](methods.md) | Commands, trace definitions, limitations, native controls and optical validation |
| [Timing](timing.jsonl) · [Compatibility and IPC](checks.json) · [Sustained run](soak-results.txt) | Machine-readable summaries and trace hashes, plus the longer run's output |

## Motion

The target is 1000/144 = **6.9444 ms per refresh**. It is a throughput constraint. A pipeline can present every 6.94 ms while showing input several intervals old. The first priority is closing the gap between **fresh input, changed geometry and pixels**.

Two 1.7 s horizontal swipes per timed trial, same 752 physical pixel displacement each direction. The wide 820-logical-pixel window crosses a desktop snap zone. The narrower 600-pixel control stays inside the desktop. The separate diagnostic run showed `wl_touch.down`, `xdg_toplevel.move`, `systemMove true` and a visibly moved window. A mouse-source injection is a control for routing, not a physical mouse.

| Trial | Delivered events | Composite attempts | Queue calls | Layer presents | Presents/s | p95 gap | Worst gap |
|---|---:|---:|---:|---:|---:|---:|---:|
| Wide touch A | 410 | 491 | 308 | 306 | 89.5 | 20.84 ms | 125.02 ms |
| Wide touch B | 410 | 448 | 316 | 315 | 92.2 | 20.84 ms | 125.02 ms |
| Interior touch A | 411 | 492 | 336 | 334 | 97.7 | 20.84 ms | 34.73 ms |
| Interior touch B | 411 | 493 | 335 | 333 | 97.3 | 20.84 ms | 41.67 ms |
| Interior mouse | 412 | 493 | 338 | 340 | 99.1 | 20.84 ms | 20.84 ms |

The windows cut through in-flight work. Present counts can differ slightly from queue counts in either direction. Each row has zero detected SF polling discontinuities. Three findings matter.

1. **The input generator itself is limited.** Android recorded 490–491 UI-thread input slices, but only 410–412 event deliveries in ~3.42 s. [AOSP shell input](https://android.googlesource.com/platform/frameworks/base/+/master/services/core/java/com/android/server/input/InputShellCommand.java#99) defaults to 120 Hz. The event timestamp was already 5.67–5.79 ms old at median dispatch, about 8.04–8.28 ms at p95. Synthetic timing, resampling and batching are included. Real touch hardware might do better or worse. Do not report 98 fps as the hardware ceiling or 144 minus 98 as dropped frames.
2. **The longest plateau has a geometry explanation.** KWin's default snap band and swipe speed predict ~119 ms. Both ~125 ms gaps vanished in the smaller control. This supports the snap hypothesis without proving it. Window area also changed. Next hold size fixed and translate the start position, logging pre-snap and applied geometry. The 20.84 ms p95 persisted. Even well away from edges there were far more requests than queued updates.
3. **One trial had a separate wait problem.** Wide B's composite p95 reached 8.66 ms against 2.27 ms in A and 2.17–2.23 ms in the interior tests. KWin main was sleeping for about 81% of the over-budget composite time in B. Add timers around notifier wake, render scheduling, scene update and fence submission before changing priority. The host wait includes the producer's event loop. Existing markers cannot identify the exact sleep cause.

All four touch runs then recorded **216 composite attempts, zero queue calls** over the next 1.5 s. Interior A generated **4,118 damage hints for 336 queues**. Those are direct opportunities to reduce avoidable work. The benefits should be tested separately from the latency redesign.

## Continuous content

Measured on the same Android SurfaceView. Short runs exclude startup and teardown. Extra slots are whole refresh opportunities between unique layer presentations beyond the first. These counters are appropriate for continuous animation. They cannot show whether every client produced a visually distinct image.

| Workload | Seconds | Presents | Extra slots | p95 select/reply | p95 outer queue | Median ready → present |
|---|---:|---:|---:|---:|---:|---:|
| Qt Quick ListView A | 6.378 | 913 | 5 | 2.27 ms | 1.31 ms | 11.51 ms |
| Qt Quick ListView B | 6.378 | 916 | 2 | 2.29 ms | 1.35 ms | 11.26 ms |
| SDL Wayland window | 6.003 | 861 | 3 | 2.36 ms | 1.28 ms | 11.28 ms |
| SDL X11 window | 6.002 | 855 | 9 | 2.49 ms | 1.35 ms | 14.67 ms |
| SDL fullscreen A | 6.000 | 856 | 8 | 2.52 ms | 1.27 ms | 12.33 ms |
| SDL fullscreen B | 6.001 | 861 | 3 | 2.50 ms | 1.28 ms | 12.36 ms |

All six had a p99 interval of about 6.946 ms and a worst interval of 13.89 ms. The last column includes time the display pipeline needs. These are different stages with overlapping work. Do not sum percentiles. The 3.39 ms difference between X11 and Wayland frame-ready age is descriptive. It does not establish an equivalent input-latency penalty.

**Sustained test.** A 180 s SDL swap loop plus a Qt Quick list, with possible occlusion of SDL, produced 24,739 layer presents over 172.084 s of the common cut. Rate 143.76/s. There were 37 extra slots, roughly 0.15% of observed refresh opportunities. First and last 30 s each delivered 4,313 presents. Android reported thermal status 0 throughout, battery temperature 25.0–25.2 °C and 84% battery. The test was on battery with wireless ADB. This is a light scene. It does not establish thermal equilibrium, energy efficiency or sustained heavy browsing/gaming performance.

**Compatibility probes.** Turnip Vulkan 1.4.368 completed 240-frame cube requests over both Wayland and XCB. H.264, HEVC, VP9 and AV1 each yielded 60 pixel-exact 640×360 VA-API downloads. PyQt6 was unavailable, so the scroll fixture used the installed qml6 runner. No broad productivity-app, physical trackpad, camera or high-bitrate 4K compatibility claim follows.

## Architectural boundaries

| Constraint | Who can change it | Practical consequence |
|---|---|---|
| Physical sample rate, panel scanout, pixel response | Hardware and firmware | Measure optically. A 144 Hz mode cannot guarantee sub-7 ms touch-to-light. |
| Android input routing, thermal limits, compositor ownership and final display mode | Android and OEM policy | Use public refresh votes and real callbacks. An ordinary app cannot guarantee exclusive physical planes, clocks or exact scanout. |
| Gralloc layout and supported KGSL exports | Vendor plus guest driver | The observed final buffers were uncompressed. The guest driver explicitly rejects non-linear shared imports. A private usage bit cannot fix that. |
| Buffer ownership, queue depth, timestamps, damage IPC, cursor and gesture semantics | Portal and ArchPortal | Change the protocol and the presenter without replacing the desktop. |
| Legacy CPU upload, X11 translation, client redraw and toolkit timers | Selected renderer and application stack | Keep compatible paths, optimize the active one and avoid forcing all apps through a single toolkit policy. |
| Android sandbox, inaccessible device nodes and app-specific kernel features | OS and vendor | Probe seccomp, memfd, KGSL and fence behavior. A simulated render-node identity cannot supply missing kernel functionality. |

## Dependency-ordered engineering plan

The estimates below are opportunity sizes or proposed acceptance targets, never benchmarked improvements. Priorities favor visible direct manipulation, then tails and energy. Every new path needs a feature switch, negotiation with older guest overlays, and immediate fallback on lost capability.

| Order | Dependency | Deliverable and decision gate |
|---|---|---|
| 0 | None | **Trust the measurements.** Reproduce with the exact local binary set and native Android control. Add frame and input IDs across host and both KWin backends. Preserve real, predicted, unknown and dropped outcomes separately. Fix the history array deletion mismatch and queue-error FD ownership with tests. Establish reliable failure and lifecycle behavior before deeper changes. |
| 1 | 0 | **Repair drag cadence.** Trace event-to-geometry and per-slot wakeups. Vary speed and snap position. A/B the 1.5 ms input cap against a phase-aware complete-batch policy. Compare raw and batched input on real devices. Keep intentional snap behavior. Goal is matching native spatial lag and no avoidable stale tick. |
| 2 | 0, 1 | **One presentation authority.** Version the target/feedback protocol. Separate production credit from true present and reuse. Compare existing BufferQueue against ASurfaceControl plus AHB, timeline and release callbacks. Retire the 100 ms margin workaround only with the replacement scheduler. One proven excess queued frame is worth 6.94 ms. |
| 3 | 0, validated wake ordering | **Cut duplicate work.** Coalesce hints, retire full-rate empty bursts early, keep guaranteed first wake. Measure idle monitor cost. These can ship independently of the new presenter. Require no callback starvation or first-input regression. |
| 4 | 1–2 | **Cursor and gesture fidelity.** Separate sprites for pointer-only motion. Keep pen/capture timestamp semantics, confinement and undo on cancel. Compare overlay and normal composition with optical and pixel tests. |
| 5 | 0, 2 | **Harden GPU synchronization and damage.** Prove mixed-client fences, inspect per-slot repairs, blur age, state changes and partial updates. Any synchronization correctness failure blocks rollout immediately. Only then trial fullscreen promotion and UBWC separately. |
| 6 | 0, 3 | **App responsiveness.** Profile chooser, process launch, widget timing and Xwayland costs. Optimize measured tawcroot slow paths, eliminate redundant video copies where supported and test browser/office/media workloads. Promote an app-specific regression here to the front if it dominates the target workflow. |
| 7 | All candidate changes | **Sustained acceptance.** Repeat optical and 30–60 minute load tests under thermal and memory pressure, power and mode transitions, rotation and non-KGSL fallback. Ship only verified combinations. |

**Decision rule.** If client commits are late, fix toolkit scheduling or synchronization. If KWin has fresh geometry and sleeps past selection, fix the notifier/timer contract. If frames are ready early but wait an extra measured display interval, change presentation depth. If heavy fullscreen loads saturate GPU or memory, promote buffers or tackle compression. These diagnoses require distinct experiments. The present data make a full compositor rewrite, mandatory Vulkan migration or replacement execution engine a poor first investment.
