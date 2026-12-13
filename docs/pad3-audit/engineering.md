# Pad 3 engineering results · 13 December 2026

The biggest change so far is motion during a window drag. In a repeatable two-swipe test on the physical Pad, the desktop went from **329–337 to 410 layer presentations** in about 3.43 seconds. The p95 gap fell from **20.84 to 13.89 ms**. Only **10** composition attempts followed lift in the next 1.5 seconds, down from **216**. None of those post-lift attempts queued an image in these three runs. The gain is in cadence and avoided work. The experiment cannot measure photons, battery life or superiority over a Linux desktop.

## What was compared

OnePlus Pad 3 OPD2415, Android 17, landscape 3392 × 2400, Debug app.polarbear, KWin 6.8.4, Mesa 27.0.0, KGSL and tawcroot. Built the working checkout on main (a28d817 plus existing edits) before changing scheduling. Rebuilt and installed Debug in place at each checkpoint. The older [audit](README.md) describes a different installed binary. No change to Stable, guest packages, snapping, persistent display settings or idle video refresh policy.

[Trials](engineering/trials.jsonl) store APK and trace SHA-256 per run. [Checks](engineering/validation.json) include unsuccessful controls. [Long starts](engineering/tails.jsonl) include individual gaps. Raw traces, guest output, recordings and APKs stay under local target/pad-engineering. The hashes identify tested binaries, since HEAD alone cannot reconstruct a dirty checkout. Timing arrays generally give count, median, p95, p99 and maximum in ms. A present array counts **intervals** between distinct SurfaceFlinger timestamps. Add one for a nonempty series. Repeated pixels can have distinct timestamps. The Running field gives scheduler slices and percent of one core.

| Checkpoint and intervention | Presentations during dispatch | p95 gap | Main observation |
|---|---:|---:|---|
| baseline, two interior drags | 337 / 329 | 20.84 ms | 411 / 410 Android deliveries |
| ownership2, host IDs and descriptor fixes | 329 / 327 | 20.84 ms | 323 / 321 selections saw a changed batch |
| phase0, 1.5 ms cap | 336 | 20.84 ms | Control with instrumentation |
| longwait, 3.2 ms cap | 329 | 20.84 ms | A larger cap alone failed |
| nowait, no input wait | 392 | 13.89 ms | Steady worst gap still 20.84 ms |
| raw, no wait and unbuffered | 408 | 13.89 ms | Extra dispatches on physical touch |
| recover, recover after an empty tick | 408 | 13.89 ms | Normal buffered input, 1.5 ms cap |
| fences, including shorter wake tail | 408 / 405 | 13.89 ms | 10 / 9 attempts after release |
| batch, batched receive | 408 / 404 | 13.89 ms | 9 / 8 attempts after release |
| readers, demand-aware monitoring | 410 | 13.89 ms | 402 changed batches, 398 queued |

Only use single-period 6,944,444 ns captures for the 144 Hz comparison. These are short repeated trials, with sequential builds and varying background activity. Differences of a few presentations are inconclusive. The two synthetic gestures restart at reversal. The readers run's worst gap over the complete sequence was 41.67 ms. Trimming 150 ms at each end of each leg gives 13.89 ms worst versus 20.84 ms on both baseline legs combined. Unused intervals on a 120 Hz input stream, static surfaces or intentional snaps do not count as dropped frames.

## Input, gesture routing and cursor

[sys.rs](../../src/android/anland/sys.rs) in awaiting_input_batch previously stopped looking for the next input flush after 1.5 display periods. At 120 deliveries/s on a 144 Hz display, a single empty tick can leave the previous flush nearly two periods old. Selection then races ahead of the new batch. Keep eligibility to 2.5 periods, preserving the existing 1.5 ms maximum wait and the tighter GPU/latch deadline. [consumer.rs](../../src/android/anland/consumer.rs) traces the flushed and selected IDs, slot, generation, queue and skip decisions. This associates host decisions with input. It cannot prove which sample KWin used or which pixels were displayed.

[Temporary KWin geometry probe](geometry.py) recorded 205 / 204 positions including initial samples over two monotonic legs of +286.98 and −285.70 logical pixels (600-wide control). At 900 ms per leg the final monitoring build recorded 108 / 108 positions. At 2350 ms it recorded 283 / 282. Both had 13.89 ms worst steady presentation gaps. The JS observer adds work and is unloaded after the test. Keep the wide snap case separate.

In two 13-second windows of a hands-on drag on the intermediate phase build, buffered input yielded 1,872 flushes and 1,851 layer presentations. Unbuffered yielded 3,744 flushes and 1,817 presentations. Both had 6.95 ms p95 and 13.89 ms p99. The user felt no difference. These are separate physical gestures without matched trajectories. The long trace lacks the event-age data needed to claim a latency win. Keep buffered touch and reserve portal_raw_finger for Debug experiments via [PortalActivity](../../src/android/kotlin/app/polarbear/PortalActivity.kt).

[DesktopControlView](../../src/android/kotlin/app/polarbear/DesktopControlView.kt) and [pointer_capture.rs](../../src/android/utils/pointer_capture.rs) preserve captured pointer event times through JNI and notify the batch wait without consuming simultaneous winit input. Shell mouse routing succeeded. Physical trackpad, pen, confinement and cancellation still need device tests. The native sprite control below is isolated. A production cursor needs negotiated shape, scale, hotspot, visibility, confinement, output mapping and atomic handover to KWin during capture, drag icons, rotation and recording. A second independently drawn cursor risks visible duplication or stale state.

## Ownership, presentation and redundant work

* [GameActivityEvents.cpp](../../patches/android-activity/android-games-sdk/game-activity/prefab-src/modules/game-activity/src/game-activity/GameActivityEvents.cpp) frees all three history arrays with delete[] and avoids zero-history allocations. [anw.rs](../../src/android/anland/anw.rs) and the consumer carry owned fence descriptors through dequeue, cancel, skip, queue and shutdown. The observer duplicates a fence before queue. The queue path transfers ownership even on error, avoiding a second close after the descriptor number is reused. See [Android native window contract](https://android.googlesource.com/platform/frameworks/native/+/refs/heads/main/libs/nativewindow/include/system/window.h). The native suite exercises descriptor reuse and array cleanup.
* Slot release is evidence for reuse. The successor guess in estimate_from_release is only a prediction. Keep it out of presentation reporting. A queued desktop frame is still used for readiness. On the readers build, disabling the estimator yielded 15 and 7 extra slots in 8 s of fullscreen load. Enabled gave 11 on the clean control. Exclude est-a with mixed periods. No consistent win.
* [Damage listener](../../src/android/anland/consumer.rs) collapses outstanding hints to a pending bit and receives up to 16 datagrams with MSG_WAITFORONE. Before batching the two drags needed 4,122 and 4,108 receives. Afterward 1,241 and 1,280 receives covered at least 4,118 and 4,107 messages. KWin still sends individual messages. The accelerated input tail falls to 60 ms only with live hints. Longer overlapping demands and the separate display vote survive. The sparse 733 ms probe produced 14 presentations, 729.28–743.17 ms apart. Recheck slow clients and producer loss before enabling further reductions.
* [Launch monitor](../../src/android/guest/launch.rs), [procfs](../../src/android/guest_procfs.rs), [stat parser](../../src/core/guest_procfs.rs) and [reader watches](../../src/android/guest_procfs/readers.rs) avoid duplicate sampling, per-stat field vectors and most unread thread walks. Regular process scans and residency updates continue. A retained reader activates full scans at the next monitor poll, with a 6 s hold. An unread system refreshes thread estimates every 10 s. Watch failures restore full sampling. An occasional first read can see an older estimate. Thread walks ran on 1/6 idle scans and 6/6 with a reader (28 samples, 27 changes). Idle monitor use went from 1.67% to 1.41% of one core in unequal short windows. Treat this as directional.
* Rollbacks via files/anland-tuning use hinted_input_ms=1500, batch_damage=0 and watch_cpu=0. Restart the corresponding listener and monitor for the latter two. Never overwrite existing user tuning.

## Native control and sustained workload

[MotionControl](native/MotionControl.java) moves a rectangle with the same displacement and gesture duration. With the first sample through last sample plus 50 ms as the shared window, Android Canvas had 409 layer presentations for 410 deliveries (control2), versus Portal's 339 / 330 before and 411 after. The native app has much less work. This compares cadence only. Discard the first prototype's pending signals and control3's incomplete logcat records.

Control4 collects callbacks in memory. Its polling includes multiple refresh modes, so use it only to study ownership. [Transaction](https://developer.android.com/reference/android/view/SurfaceControl.Transaction) completion with a present fence and independent buffer release worked on this device. A static sprite produced 408 completion records. Four full-screen hardware buffers hit 81 no-free-slot callbacks and 349 submissions. Six hit zero and 410. The final held buffer had no release yet at collection. The single worker, renderer and callback delays can all affect this result. Six full-sized RGBA buffers alone cost about 186 MiB before padding. No basis to replace Portal's queue or prescribe six buffers universally.

[Three-minute overlap](engineering/soak.txt) on readers had 24,727 desktop presentations over 172.04 trimmed seconds, 143.73/s, 43 extra slots, 6.95 ms p99, 13.89 ms max and no breaks. Thermal status was 0 throughout. SDL and QML may occlude one another. This measures the desktop layer and does not establish sustained per-client freshness, battery savings or 30-minute stability. The original audit averaged 143.76/s.

The readers build passed Wayland and XCB Vulkan cube runs and 60-frame VAAPI reference comparisons for H.264, HEVC, VP9 and AV1. These include downloads for verification. Early visual captures included window fades and one transport failure. [SDL fixture](../../tests/compat/sdl_probe.py) now separates the pattern from transitions with neutral guard periods. All four guarded Wayland and X11 recordings passed the unchanged interior pixel checks. No broad claim about synchronization under resize, rotation, mixed refresh or non-KGSL paths follows.


## Diagnosing the remaining long intervals

In readers/4-fullscreen, 25 consecutive dequeue starts were over 10.42 ms apart. In all 25 the previous CPU submission finished within 6.944 ms of its start. In 22, the scheduler trace showed at least two wakes from anland-vsync. In 17 of those 22 the next damage batch timestamp followed the first wake. The gaps include both scheduler delay and waiting for client work. They cannot be attributed to GPU saturation or Android from this evidence. [tails.py](tails.py) reports wakes as time since dequeue start paired with runnable delay, both in ms. Counter timestamps include listener dispatch overhead.

The ticks build isolated the two queue controls. With prediction and drain both enabled, the two fullscreen runs recorded 12 and 6 extra intervals. Disabling only predicted deferral recorded 7 and 4, but p95 ready-to-present reached **19.95 ms** on the second run versus 13.86 and 14.19 ms on controls. Only two actual predicted deferrals were counted across those controls. Keep prediction. A throughput-only win can hide extra queued latency.

The checkout advanced to 5a674474 before the grace build, including other changes to guest execution. Use only same-APK comparisons within this second series. The [archived experimental patch](engineering/damage-grace.patch) applies to 5a674474. The test toggles damage_grace_us between 0 and 1800. When a high-rate sequence has no pending hint on a tick, the render thread can briefly sleep on the existing wake descriptor. The first new damage notification can now wake that sleep even though the burst is still active. Timing is relative to vsync and capped at one third of the period. Full-rate input bursts, external displays, low rates and long inter-frame gaps bypass it. No speculative GPU submission. A late wake still goes through the normal prediction, buffer and fence checks. An event at timeout can cause an extra wake. Watch for stale wakeups, skips and increases in ready-to-present tails.

**Decision** — exclude that patch from the current build. Two fullscreen controls had 8 and 9 extra refresh intervals, versus 6 and 11 enabled. Of ten grace observations in the enabled runs, only three saw pending damage and two of those were deferred. Only one immediately preceded a dequeue. The enabled worst gap reached 20.84 ms versus 13.89 ms in both controls. A mechanism which wakes once per late commit adds complexity without a demonstrated net gain here.

### Reproduce on a clear Debug desktop

Run from the repository root. Set $serial to the connected Pad and $tp to trace_processor_shell. Use a fresh directory. The [measurement protocol](methods.md) covers dependencies, surface visibility and the separate controls. The experiment script expects no prior tuning file and restores default tuning on exit. An interrupted device connection needs a check of that file before the next run.

```powershell
$tools = "docs/pad3-audit"
$out = "target/pad-recheck"
./scripts/build_android_variants.ps1 -DebugOnly *> target/pad-recheck-build.log
./scripts/install_portal_debug.ps1 -DeviceId $serial -Confirm:$false
adb -s $serial shell am start -n app.polarbear/.PortalActivity
./docs/pad3-audit/native/tests.ps1 -Serial $serial
cargo test --locked --test android_integration_policy --test pointer_class --test anland_protocol --test presentation_resize
# Only on 5a674474 with the archived grace patch applied
python "$tools/experiment.py" $serial $out "off1,1500,60,1,0,grace=0,fullscreen" "on1,1500,60,1,0,grace=1800,fullscreen" "on2,1500,60,1,0,grace=1800,fullscreen" "off2,1500,60,1,0,grace=0,fullscreen" "on3,1500,60,1,0,grace=1800,scroll,move,pulse"
python "$tools/capture.py" $serial "$out/geometry" move --geometry --drag-ms 900 --seconds 10 --interior --latency
foreach ($tag in "off1","on1","on2","off2","on3","geometry") {
    python "$tools/analyze.py" $tp "$out/$tag" > "$out/$tag.jsonl"
}
python "$tools/tails.py" $tp "$out/off1" "$out/on1" "$out/on2" "$out/off2"
python "$tools/soak.py" $serial "$out/steady" 180
python "$tools/summarize_soak.py" "$out/steady"
```

The separate native control uses [build.ps1](native/build.ps1), adb install of target/pad-engineering/native/control.apk and [run.py](native/run.py) with serial and fresh output directory. It requires a dedicated app.polarbear.motioncontrol installation. The temporary fixture was removed after testing. The standalone NDK tests substitute only the app-specific thread priority hook. On the grace build the history probe passed, along with 54 Android Rust tests and 91 host tests.


## Input wake path on current source

[BatchWake](../../src/android/anland/sys.rs) and [wait_for_input_batch](../../src/android/anland/consumer.rs) replace unconditional eventfd writes with a single-waiter notification. The waiter publishes its mode, then rechecks the authoritative monotonic flush time before sleeping. An already-arrived batch avoids sleeping. An arriving producer clears the armed word and wakes the waiter. A private futex checks that word and waits to an absolute monotonic deadline. This removes the eventfd read on a successful direct wake and avoids carrying unused notifications into later frames. The existing input budget, KWin wire data and latch prediction remain unchanged. On unexpected timed-wait errors the thread switches to eventfd. Set input_futex=0 for the armed eventfd control. Both paths skip inactive notifications, so this comparison isolates the mechanism only. The syscall reduction follows from the source. No energy or total syscall count was measured.

The new Pad test covers notifications before and during sleep, timeout, an unarmed producer and coalescing in the fallback. As with the previous build, the on-device suite had 54 Rust tests, replacing the experimental grace test with the wake test. Actual missed wakeups would show up as more late batch selections, so check tails as well as the median.

```powershell
python "$tools/experiment.py" $serial $out "efd1,1500,60,1,0,futex=0,move" "direct1,1500,60,1,0,futex=1,move,move" "efd2,1500,60,1,0,futex=0,move"
foreach ($tag in "efd1","direct1","efd2") {
    python "$tools/analyze.py" $tp "$out/$tag" > "$out/$tag.jsonl"
}
```


| 5a674474 plus wake changes, in test order | Matched changed batches | At least 3 ms | Flush to selection p95 / p99 | Layer presents | Render CPU, one core |
|---|---:|---:|---:|---:|---:|
| Armed eventfd A | 400 | 42 | 6.41 / 7.03 ms | 401 | 7.35% |
| Direct A | 403 | 21 | 1.25 / 6.74 ms | 404 | 7.30% |
| Direct B | 404 | 9 | 0.23 / 6.29 ms | 407 | 7.26% |
| Armed eventfd B | 397 | 32 | 6.57 / 6.90 ms | 401 | 7.18% |

All four runs had a 13.89 ms p95 layer interval at 144 Hz. At the descriptive 3 ms threshold, 74/797 (9.3%) versus 30/807 (3.7%) matched selections were late. A cutoff near a cluster boundary can give a dramatic percentile change. The threshold was chosen after inspecting p95, and the four short runs are insufficient to estimate long-run variation. The median flush-to-selection times were all about 60 µs. The trace uses the start of a host flush and the first selection seeing a changed batch. Merged or unseen batches are outside that statistic. Neither CPU savings nor earlier physical scanout are established. The two direct runs still had 9–10 post-lift attempts and median ready-to-present near 11.6 ms. No timed-wait fallback warning appeared in the checked log. The installed Debug APK hash matched inputwake.apk. No tuning file remained.

## Open gates

Keep KWin, KGSL and tawcroot. Instrument actual applied input IDs in both KWin backends next, then negotiate separate presentation, discard and release signals before changing queue depth. Require pixel and lifecycle tests for partial damage, mixed-client fences and any independent cursor. Repeat the physical gesture test on the final build with synchronized optical capture, a matched Linux control and a 30–60 minute load. The archived soak, media and guarded visual runs predate the wake change. The present measurements leave software bottlenecks open.

## Real applications on Debian and the ChatGPT drag fix

After the earlier Arch trials the open Debug workspace changed to Debian 13, KWin 6.3.6, 2.75 scale, ChatGPT 26.1201.41126, Firefox 161.0.1. The initial Arch workspace had no ChatGPT package. Tests on Debian used the existing install. The latest installed Debug APK SHA-256 is 414a68c1f023c92e2807525e26ec8de0cc46495f1081ddc4777fff1e7344db56.

### Why ChatGPT jumped

The [optional app installation](../../src/core/optional_apps.rs) gets the official ARM64 package. [Launcher integration](../../src/android/guest/optional_apps.rs) generates a desktop entry in the guest user's applications directory. The Debian package's own Exec was chatgpt %U. The managed launcher supplied the text-input and shortcut flags. The live window was an X11 client under XWayland. A finger-source shell swipe on its blank title bar from (2230,390) to (2450,390) moved its origin from (484,340) to (1681,373) in one observed step, **1,197 physical pixels horizontally**. Remaining steps were at most four pixels. Observing XTranslateCoordinates every ~8 ms can miss steps. Restored the window to its start.

The finger was about 1,745 pixels inside the window at contact. Its grab offset just after the jump was about 631 pixels, close to 1745/2.75. That is consistent with mixed coordinate spaces in a client-initiated move. [KWin X11 request handling](https://github.com/KDE/kwin/blob/v6.3.6/src/netinfo.cpp#L206) converts the X root coordinates and [starts the move at the supplied point](https://github.com/KDE/kwin/blob/v6.3.6/src/events.cpp#L1297). We did not capture the raw client message, so the exact faulty conversion remains unproven. No snap threshold was changed.

A temporary profile of the same binary with native Wayland issued xdg_toplevel.move using the matching wl_touch.down serial twice. It waited 390 and 441 ms respectively before requesting a move, which leaves an initial hold threshold. The second 220 px swipe moved 135.5 px after the hold. No large initial jump. The [Debian and Arch integration](../../src/android/guest/setup.rs) now selects --ozone-platform=wayland for the ChatGPT Electron desktop entry alone. Explicit backend choices and unrelated desktop entries keep their existing policy. The vendor package, executable and system entry were untouched. The updated helper generated a user entry that differed by just that flag. Two guest launcher tests passed. Existing proven copies receive the option at startup. A custom launch command can still select X11.

After installing the chat build, launched the actual profile through gio launch on the normal entry. X11 tree matches went to zero. Two 1.15 s finger-source gestures at y=289 between x=2230 and x=2450 gave 177 KWin observations including move state changes, with a maximum horizontal step **2.66 physical pixels**. Start and end were 159 and 158.63 logical x, both at y=87. This compares separate observation methods and differently placed windows. The jump was much larger than either sampling interval. [Watch the drag](watch_drag.py) through the desktop broker for 12 s and multiply the reported KWin distance by the current scale. Verify the blank title area first. The app's own drag recognition delay, real finger behavior after the change, IME composition, shortcut handling and file dialogs still need separate coverage.

### Input work and timing confidence

Additional direct-wake runs on the inputwake build (capA and capC) had 86/779 matched selections at least 3 ms late at the same 1.5 ms cap. This overlaps and exceeds the earlier eventfd result. Treat the earlier p95 win as sample-dependent. Raising the cap to 2.3 ms gave 68/807 and longer waits on empty ticks. Keep the existing cap. The touch build eliminates the boxed pointer iterator in [winit](../../patches/winit/src/platform_impl/android/mod.rs) and issues the touch demand extension at the shared frame marker, instead of once per point plus once for the marker. It still forwards points immediately, including multi-touch order. This avoids a redundant early kick. A running display tick can still race the batch. Three Arch drags delivered 406, 407 and 403 layer presentations and 13.89 ms p95 gaps. A no-change/no-hint filter would have suppressed a real queue in the capB control, so it was rejected.


### Firefox and launching applications

[Browser workload](apps.py) runs native Firefox with an isolated profile against a loopback server. Each page lays out 600 cards with CSS filters, gradients, shadows and a sticky header. A requestAnimationFrame callback scrolls ~14,400 CSS pixels over six seconds. This exercises layout and rendering. It does not measure wheel or finger latency. Actual navigation loads the next document. The apps case also launches Konsole and Kate after the second page. The revisit case repeats both URLs in the same process. ChatGPT stayed open. Both captures had continuous 144 Hz period reports with zero detected polling breaks. The layer interval column trims each page to a 4.25 s interior to avoid navigation. Its maximum and the full-page callback maximum have different clocks, boundaries and meanings.

| Page | Firefox callback count | Browser worst gap | Layer p99 / worst | Cache2 I/O CPU over final 5 s |
|---|---:|---:|---:|---:|
| Initial test 1 | 796 | 130.38 ms | 13.89 / 55.56 ms | 1,235 ms |
| Initial test 2 | 861 | 15 ms | 6.95 / 13.89 ms | 1,198 ms |
| Repeat test 1 | 805 | 118.96 ms | 13.89 / 27.78 ms | 1,511 ms |
| Repeat test 2 | 861 | 16 ms | 6.95 / 13.89 ms | 471 ms |
| Revisit 1 | 863 | 15 ms | 6.95 / 6.95 ms | 0.38 ms |
| Revisit 2 | 850 | 35 ms | 13.89 / 34.73 ms | 557 ms |

The first page in both new profiles stuttered. The same page on a repeat visit had the best layer cadence. Cache CPU time includes work unrelated to page navigation. It cannot by itself identify the cause. No Firefox preferences in the user profile or browser packages were changed. Next compare repeated starts with a warmed isolated profile, storage and shader activity, and actual input during navigation before changing runtime defaults.

[Window map observer](window_launch.py) timed two runs from process launch to a KWin windowAdded notification received over D-Bus. Firefox took 1,154 / 1,095 ms, Konsole 414 / 407 ms and Kate 501 / 487 ms. Kate used a different PID from its launcher, so its result depends on the class match. These include IPC and the polling interval, and stop before the window is necessarily interactive. The temporary windows were closed after testing.

```powershell
python docs/pad3-audit/capture.py $serial target/pad-recheck/browser apps --seconds 40 --latency
python docs/pad3-audit/capture.py $serial target/pad-recheck/return revisit --seconds 50 --latency
python docs/pad3-audit/analyze.py $tp target/pad-recheck/browser target/pad-recheck/return
```

Use scripts/guest_exec.py's Session.connect(serial).run_desktop with the command python3 -c followed by a shell-quoted copy of window_launch.py or watch_drag.py for the two guest-only checks. The current APK passed 104 host tests. Two launcher fixture tests ran with the current helper in the Debian guest. The earlier Android pacing and visual suites were on intermediate builds. Debian package verification (dpkg -V chatgpt) printed no discrepancies. The Debug desktop retains the corrected launcher. Stable was never used.
