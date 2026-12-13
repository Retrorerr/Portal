package app.polarbear

import java.io.IOException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

fun testControlDispatch() {
    var switches = 0
    lateinit var queued: Runnable
    val late = runCatching {
        dispatchControl({ queued = it; true }, { check(it === queued) }, 0) { switches++ }
    }
    check(late.exceptionOrNull()?.message == "Portal is busy")
    queued.run() // Simulate a callback that escaped removeCallbacks.
    check(switches == 0)

    val started = CountDownLatch(1)
    val release = CountDownLatch(1)
    lateinit var worker: Thread
    val running = try {
        runCatching {
            dispatchControl({ task ->
                worker = thread { task.run() }
                check(started.await(2, TimeUnit.SECONDS))
                true
            }, { error("Already running") }, 100) {
                started.countDown()
                release.await()
                switches++
            }
        }
    } finally {
        release.countDown()
    }
    worker.join()
    check(running.exceptionOrNull() is IOException)
    check(running.exceptionOrNull()?.message == "Request started and may still complete")
    check(switches == 1)
    check(dispatchControl({ it.run(); true }, {}, 1000) { 42 } == 42)
}
