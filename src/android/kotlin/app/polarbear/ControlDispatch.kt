package app.polarbear

import java.io.IOException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/** Only one side can claim the request, even if the looper has dequeued it. */
internal fun <T> dispatchControl(
    post: (Runnable) -> Boolean,
    remove: (Runnable) -> Unit,
    timeoutMs: Long,
    block: () -> T,
): T {
    val pending = AtomicBoolean(true)
    val done = CountDownLatch(1)
    val deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(timeoutMs)
    var result: Result<T>? = null
    val task = Runnable {
        if (!pending.compareAndSet(true, false)) return@Runnable
        result = runCatching {
            if (System.nanoTime() - deadline >= 0) throw IOException("Portal is busy")
            block()
        }
        done.countDown()
    }
    if (!post(task)) throw IOException("Portal is unavailable")
    val finished = try {
        done.await(deadline - System.nanoTime(), TimeUnit.NANOSECONDS)
    } catch (_: InterruptedException) {
        Thread.currentThread().interrupt()
        false
    }
    if (!finished && pending.compareAndSet(true, false)) {
        remove(task)
        throw IOException("Portal is busy")
    }
    // A started handler may already have scheduled a workspace switch.
    if (done.count != 0L) throw IOException("Request started and may still complete")
    return checkNotNull(result).getOrThrow()
}
