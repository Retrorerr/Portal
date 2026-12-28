package app.polarbear

import app.polarbear.TouchpadGestures.Point
import kotlin.math.abs

private class Recorder {
    val log = mutableListOf<String>()
    /** Where the pointer is, in finger millimetres from its start. */
    var x = 0f
    var y = 0f
    var scrolled = 0f
    val gestures = TouchpadGestures(
        move = { dx, dy ->
            x += dx
            y += dy
            if (log.lastOrNull() != "move") log += "move"
        },
        button = { code, pressed -> log += (if (code == TouchpadGestures.PRIMARY) "L" else "R") + if (pressed) "+" else "-" },
        scroll = { dx, dy, finished ->
            scrolled += Point(dx, dy).distance()
            log += if (finished) "scroll-end" else "scroll"
        },
        pinch = { phase, _ -> log += "pinch-$phase" },
    )

    fun tap(at: Long, length: Long = 80) {
        gestures.down(at, Point(10f, 10f), buttonsDown = false)
        gestures.up(at + length)
    }

    fun drag(from: Long, to: Long) {
        gestures.down(from, Point(10f, 10f), buttonsDown = false)
        gestures.moveOne(from + 10, Point(14f, 10f))
        gestures.moveOne(from + 20, Point(20f, 12f))
        gestures.up(to)
    }

    fun expect(vararg events: String) {
        check(log == events.toList()) { "expected ${events.toList()} but got $log" }
    }
}

fun main() {
    val gap = TouchpadGestures.TAP_GAP_MS

    // A single tap presses at once and releases when no second touch follows.
    Recorder().apply {
        tap(0)
        expect("L+")
        check(gestures.nextDeadline == 80 + gap)
        gestures.timeout(80 + gap - 1)
        expect("L+")
        gestures.timeout(80 + gap)
        expect("L+", "L-")
        check(gestures.nextDeadline == 0L)
    }

    // Double-tap-and-drag holds one press for the whole drag: no double click.
    Recorder().apply {
        tap(0)
        drag(from = 150, to = 900)
        expect("L+", "move", "L-")
        check(gestures.nextDeadline == 0L)
    }

    // Two quick taps are a double click, the second press also held briefly.
    Recorder().apply {
        tap(0)
        tap(150)
        expect("L+", "L-", "L+")
        gestures.timeout(230 + gap)
        expect("L+", "L-", "L+", "L-")
    }

    // A triple click keeps alternating cleanly.
    Recorder().apply {
        tap(0); tap(140); tap(280)
        gestures.timeout(360 + gap)
        expect("L+", "L-", "L+", "L-", "L+", "L-")
    }

    // A lift just before the drag threshold still completes a double click.
    Recorder().apply {
        tap(0)
        tap(150, TouchpadGestures.DRAG_HOLD_MS - 1)
        gestures.timeout(150 + TouchpadGestures.DRAG_HOLD_MS + gap)
        expect("L+", "L-", "L+", "L-")
    }

    // ACTION_UP may reach the recognizer before the scheduled hold callback.
    // The same contact must produce the same click count in either order.
    for (length in listOf(TouchpadGestures.DRAG_HOLD_MS, TouchpadGestures.TAP_TIME_MS)) {
        for (timerFirst in listOf(true, false)) {
            Recorder().apply {
                tap(0)
                gestures.down(150, Point(10f, 10f), buttonsDown = false)
                if (timerFirst) gestures.timeout(150 + length)
                gestures.up(150 + length)
                gestures.timeout(150 + length + gap)
                expect("L+", "L-")
                check(gestures.nextDeadline == 0L)
            }
        }
    }

    // A second touch that rests becomes a drag without moving first.
    Recorder().apply {
        tap(0)
        gestures.down(150, Point(10f, 10f), buttonsDown = false)
        gestures.timeout(150 + TouchpadGestures.DRAG_HOLD_MS)
        expect("L+")
        gestures.moveOne(400, Point(10.5f, 10f))
        gestures.moveOne(410, Point(18f, 10f))
        gestures.up(1200)
        expect("L+", "move", "L-")
    }

    // After the gap the click is over and the next touch only moves.
    Recorder().apply {
        tap(0)
        gestures.timeout(80 + gap)
        drag(from = 500, to = 700)
        expect("L+", "L-", "move")
    }

    // A late touch ends the click even when the timer has not run yet.
    Recorder().apply {
        tap(0)
        drag(from = 80 + gap + 50, to = 900)
        expect("L+", "L-", "move")
    }

    // Moving or holding is not a tap.
    Recorder().apply {
        drag(from = 0, to = 100)
        gestures.down(500, Point(10f, 10f), buttonsDown = false)
        gestures.up(500 + TouchpadGestures.TAP_TIME_MS + 1)
        expect("move")
        check(gestures.nextDeadline == 0L)
    }

    // Touchscreen motion starts before the tap threshold, and still filters tiny jitter.
    Recorder().apply {
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        gestures.moveOne(200, Point(10.1f, 10f))
        expect()
        gestures.moveOne(200, Point(10.5f, 10f))
        expect("move")
        gestures.moveOne(200, Point(12f, 10f))
        gestures.up(80)
        expect("move")
    }

    // A little movement still permits a tap, including the second tap of a double click.
    Recorder().apply {
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        gestures.moveOne(200, Point(10.5f, 10f))
        gestures.up(80)
        expect("move", "L+")
        gestures.down(150, Point(10f, 10f), buttonsDown = false)
        gestures.moveOne(200, Point(10.5f, 10f))
        gestures.up(230)
        expect("move", "L+", "L-", "L+")
    }

    // A two-finger tap is a right click.
    Recorder().apply {
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        gestures.secondFinger(20, Point(10f, 10f), Point(30f, 10f))
        gestures.fingerLifted(100, Point(10f, 10f))
        gestures.up(120)
        expect("R+", "R-")
    }

    // Two fingers that travel scroll, and the scroll ends on lift.
    Recorder().apply {
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        gestures.secondFinger(20, Point(10f, 10f), Point(30f, 10f))
        gestures.moveTwo(Point(10f, 14f), Point(30f, 14f))
        gestures.moveTwo(Point(10f, 20f), Point(30f, 20f))
        gestures.fingerLifted(100, Point(10f, 20f))
        gestures.up(300)
        expect("scroll", "scroll", "scroll-end")
    }

    // Scroll deltas run against the fingers, like Android's own gesture distance.
    run {
        val deltas = mutableListOf<Pair<Float, Float>>()
        val gestures = TouchpadGestures(
            move = { _, _ -> }, button = { _, _ -> }, pinch = { _, _ -> },
            scroll = { h, v, finished -> if (!finished) deltas += h to v },
        )
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        gestures.secondFinger(20, Point(10f, 10f), Point(30f, 10f))
        gestures.moveTwo(Point(10f, 14f), Point(30f, 14f))
        gestures.moveTwo(Point(6f, 20f), Point(26f, 20f))
        check(deltas.isNotEmpty() && deltas.all { it.second < 0f }) { "fingers down should scroll negative: $deltas" }
        check(deltas.last().first > 0f) { "fingers left should scroll positive: $deltas" }
    }

    // Spreading two fingers pinches.
    Recorder().apply {
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        gestures.secondFinger(20, Point(10f, 10f), Point(20f, 10f))
        gestures.moveTwo(Point(5f, 10f), Point(25f, 10f))
        gestures.fingerLifted(100, Point(5f, 10f))
        expect("pinch-Begin", "pinch-Update", "pinch-End")
    }

    // A scroll whose second finger follows late stays a scroll.
    Recorder().apply {
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        gestures.secondFinger(20, Point(10f, 10f), Point(30f, 10f))
        gestures.moveTwo(Point(10f, 10f), Point(32f, 10f))
        gestures.moveTwo(Point(10.5f, 10f), Point(32.5f, 10f))
        gestures.moveTwo(Point(14f, 10f), Point(35f, 10f))
        check(log.isNotEmpty() && log.all { it == "scroll" }) { "a late finger should scroll: $log" }
    }

    // So does one whose fingers drift apart on the way.
    Recorder().apply {
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        gestures.secondFinger(20, Point(10f, 10f), Point(30f, 10f))
        for (i in 1..20) gestures.moveTwo(Point(10f - i * 0.1f, 10f + i), Point(30f + i * 0.1f, 10f + i))
        check(log.isNotEmpty() && log.all { it == "scroll" }) { "drifting fingers should scroll: $log" }
    }

    // One finger spreading away from a still one pinches too.
    Recorder().apply {
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        gestures.secondFinger(20, Point(10f, 10f), Point(20f, 10f))
        for (i in 1..12) gestures.moveTwo(Point(10f, 10f), Point(20f + i, 10f))
        check(log.first() == "pinch-Begin") { "one finger should pinch: $log" }
    }

    // A tap followed by two fingers finishes the click before scrolling.
    Recorder().apply {
        tap(0)
        gestures.down(150, Point(10f, 10f), buttonsDown = false)
        gestures.secondFinger(160, Point(10f, 10f), Point(30f, 10f))
        expect("L+", "L-")
        check(gestures.nextDeadline == 0L)
    }

    // A physical click ends a held tap; the caller reports the click itself.
    Recorder().apply {
        tap(0)
        gestures.physicalButton(TouchpadGestures.PRIMARY, true)
        expect("L+", "L-")
        gestures.down(150, Point(10f, 10f), buttonsDown = true)
        gestures.up(200)
        gestures.physicalButton(TouchpadGestures.PRIMARY, false)
        expect("L+", "L-")
        check(gestures.nextDeadline == 0L)
    }

    // The click that took control cannot tap on the desktop.
    Recorder().apply {
        gestures.startCapture(1000)
        tap(1020, length = 40)
        expect()
        tap(1200)
        expect("L+")
    }

    // Cancelling mid-drag releases the button.
    Recorder().apply {
        tap(0)
        gestures.down(150, Point(10f, 10f), buttonsDown = false)
        gestures.moveOne(200, Point(20f, 10f))
        gestures.cancel()
        expect("L+", "move", "L-")
        check(gestures.nextDeadline == 0L)
    }

    // Input ends mid-drag (a Portal page opens, or the mode is switched off):
    // the button goes up at once and the rest of the touch does nothing.
    Recorder().apply {
        tap(0)
        gestures.down(150, Point(10f, 10f), buttonsDown = false)
        gestures.moveOne(200, Point(20f, 10f))
        gestures.reset()
        expect("L+", "move", "L-")
        gestures.moveOne(200, Point(30f, 10f))
        gestures.secondFinger(500, Point(30f, 10f), Point(40f, 10f))
        gestures.moveTwo(Point(30f, 30f), Point(40f, 30f))
        gestures.fingerLifted(100, Point(30f, 30f))
        gestures.up(600)
        expect("L+", "move", "L-")
        check(gestures.nextDeadline == 0L)
    }

    // A stroke starts where it passed the threshold: no jump, and nothing lost after.
    Recorder().apply {
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        for (step in 1..50) gestures.moveOne(step * 8L, Point(10f + step * 0.1f, 10f))
        check(abs(x - (5f - TouchpadGestures.MOTION_SLOP_MM)) < 0.01f && y == 0f) { "$x $y" }
    }

    // The same for a scroll.
    Recorder().apply {
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        gestures.secondFinger(20, Point(10f, 10f), Point(30f, 10f))
        for (step in 1..50) gestures.moveTwo(Point(10f, 10f + step * 0.1f), Point(30f, 10f + step * 0.1f))
        check(abs(scrolled - (5f - TouchpadGestures.SCROLL_SLOP_MM)) < 0.01f) { "$scrolled" }
    }

    // A finger that came to rest and rolls as it lifts leaves the pointer where it was.
    Recorder().apply {
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        for (step in 1..20) gestures.moveOne(step * 8L, Point(10f + step, 10f))
        for (step in 21..60) gestures.moveOne(step * 8L, Point(30f, 10f))
        val (restX, restY) = x to y
        gestures.moveOne(490, Point(30.2f, 10.2f))
        gestures.moveOne(500, Point(30.3f, 10.5f))
        check(y > restY)
        gestures.up(508)
        check(abs(x - restX) < 0.01f && abs(y - restY) < 0.01f) { "$x $y after resting at $restX $restY" }
    }

    // A finger that lifts while moving keeps all of its travel.
    Recorder().apply {
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        for (step in 1..30) gestures.moveOne(step * 8L, Point(10f + step * 0.5f, 10f))
        val end = x
        gestures.up(248)
        check(x == end)
    }

    // A thumb resting on the pad doesn't turn pointing into scrolling.
    Recorder().apply {
        gestures.down(0, Point(30f, 60f), buttonsDown = false)
        gestures.secondFinger(400, Point(30f, 60f), Point(50f, 20f))
        for (step in 1..40) gestures.moveTwo(Point(30f, 60.05f), Point(50f + step * 0.5f, 20f))
        expect("move")
        check(abs(x - (20f - TouchpadGestures.TAP_SLOP_MM)) < 0.1f) { "$x" }
        // It lifts, comes back and points on.
        gestures.fingerLifted(900, Point(30f, 60f))
        gestures.secondFinger(1300, Point(30f, 60f), Point(50f, 20f))
        val before = x
        for (step in 1..10) gestures.moveTwo(Point(30f, 60f), Point(50f + step, 20f))
        check(x > before + 8f)
        expect("move")
    }

    // A tap beside a resting thumb is a click.
    Recorder().apply {
        gestures.down(0, Point(30f, 60f), buttonsDown = false)
        gestures.secondFinger(400, Point(30f, 60f), Point(50f, 20f))
        gestures.fingerLifted(480, Point(30f, 60f))
        expect("L+")
        gestures.timeout(480 + gap)
        gestures.up(2000)
        expect("L+", "L-")
    }

    // Lifting the thumb instead clicks nothing.
    Recorder().apply {
        gestures.down(0, Point(30f, 60f), buttonsDown = false)
        gestures.secondFinger(400, Point(30f, 60f), Point(50f, 20f))
        gestures.fingerLifted(480, Point(50f, 20f))
        gestures.up(2000)
        expect()
    }

    // A finger that pointed, then rests while another joins to scroll, scrolls.
    Recorder().apply {
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        for (step in 1..20) gestures.moveOne(step * 8L, Point(10f + step, 10f))
        gestures.moveOne(800, Point(30f, 10f))
        gestures.secondFinger(900, Point(30f, 10f), Point(50f, 10f))
        for (step in 1..20) gestures.moveTwo(Point(30f, 10f + step * 0.4f), Point(50f, 10f + step * 0.5f))
        check(log.first() == "move" && log.last() == "scroll")
    }

    // One finger holds the button down and another drags.
    Recorder().apply {
        gestures.down(0, Point(30f, 60f), buttonsDown = false)
        gestures.physicalButton(TouchpadGestures.PRIMARY, true)
        gestures.secondFinger(100, Point(30f, 60f), Point(50f, 20f))
        for (step in 1..10) gestures.moveTwo(Point(30f, 60f), Point(50f + step, 20f))
        expect("move")
        check(abs(x - 10f) < 0.01f) { "$x" }
    }

    // The same when the button goes down with both fingers already there.
    Recorder().apply {
        gestures.down(0, Point(30f, 60f), buttonsDown = false)
        gestures.secondFinger(20, Point(30f, 60f), Point(50f, 20f))
        gestures.moveTwo(Point(30f, 60f), Point(50.5f, 20f))
        gestures.physicalButton(TouchpadGestures.PRIMARY, true)
        for (step in 1..10) gestures.moveTwo(Point(30f, 60f), Point(50.5f + step, 20f))
        expect("move")
        check(abs(x - 10f) < 0.01f) { "$x" }
    }

    // Fingers lifting one after the other from a scroll don't nudge the
    // pointer; one that stays points again.
    Recorder().apply {
        gestures.down(0, Point(10f, 10f), buttonsDown = false)
        gestures.secondFinger(20, Point(10f, 10f), Point(30f, 10f))
        gestures.moveTwo(Point(10f, 14f), Point(30f, 14f))
        gestures.fingerLifted(60, Point(10f, 14f))
        gestures.moveOne(70, Point(10f, 16f))
        gestures.moveOne(100, Point(10f, 18f))
        expect("scroll", "scroll-end")
        gestures.moveOne(300, Point(10f, 18f))
        gestures.moveOne(320, Point(12f, 18f))
        expect("scroll", "scroll-end", "move")
        check(x < 2f && y == 0f)
    }

    println("TouchpadGestures: all checks passed")
}
