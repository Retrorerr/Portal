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
