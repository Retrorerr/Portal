package app.polarbear

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.LocalServerSocket
import android.net.LocalSocket
import android.net.LocalSocketAddress
import android.os.Process
import android.util.Log
import java.io.IOException
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread

/**
 * A guest connection holds the display awake until it closes, including on
 * process exit. One to the ".cpu" socket only asks for the work to go on once
 * the screen is off, which the others imply.
 */
internal class ScreenInhibition(private val onChanged: () -> Unit) {
    private val display = AtomicInteger()
    private val cpu = AtomicInteger()
    val active: Boolean get() = display.get() > 0
    val working: Boolean get() = active || cpu.get() > 0

    fun start(context: Context) {
        // The desktop launcher passes the same per-process name to the guest.
        val name = "portal-screen-inhibit.${Process.myPid()}"
        if (!listen(name, display)) return
        listen("$name.cpu", cpu)
        observeScreen(context, "$name.sleep")
    }

    private fun listen(name: String, connections: AtomicInteger): Boolean {
        val server = try {
            LocalServerSocket(name)
        } catch (error: IOException) {
            Log.w("ScreenInhibition", "Could not listen for desktop sleep requests", error)
            return false
        }
        // Portal hosts one Activity per app process. Its exit closes the listener.
        thread(name = "screen-inhibit-listener", isDaemon = true) {
            // Not `use`: LocalServerSocket became a Closeable in Android 9, and
            // the cast ended the app on Android 8.
            try {
                while (true) accept(server.accept(), connections)
            } catch (error: IOException) {
                Log.w("ScreenInhibition", "Desktop display request listener stopped", error)
            } finally {
                runCatching { server.close() }
            }
        }
        return true
    }

    // The system can switch activities without going to sleep. Only the
    // interactive-state broadcasts correspond to display sleep and wake.
    // Keep the broadcast pending for at most the guest's delay window.
    // This cannot veto Android suspend or replace the device lock.
    private fun observeScreen(context: Context, address: String) {
        val events = Executors.newSingleThreadExecutor { task ->
            Thread(task, "screen-events").apply { isDaemon = true }
        }
        context.registerReceiver(object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                val sleeping = intent.action == Intent.ACTION_SCREEN_OFF
                val pending = goAsync()
                events.execute {
                    try {
                        LocalSocket().use { socket ->
                            socket.connect(LocalSocketAddress(address))
                            if (socket.peerCredentials.uid != Process.myUid()) return@use
                            socket.soTimeout = 5000
                            socket.outputStream.write(if (sleeping) 1 else 0)
                            if (sleeping) socket.inputStream.read()
                        }
                    } catch (_: IOException) {
                        // No running guest bus, or the delay has expired.
                    } finally {
                        pending.finish()
                    }
                }
            }
        }, IntentFilter().apply {
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_SCREEN_ON)
        })
    }

    private fun accept(socket: LocalSocket, connections: AtomicInteger) {
        val fromGuest = try {
            socket.peerCredentials.uid == Process.myUid()
        } catch (_: IOException) {
            false
        }
        if (!fromGuest) {
            socket.close()
            return
        }
        thread(name = "screen-inhibit-connection", isDaemon = true) {
            if (connections.incrementAndGet() == 1) onChanged()
            try {
                // Clients never send data; read until EOF so a stray byte never drops inhibition.
                socket.use { sock ->
                    val stream = sock.inputStream
                    while (stream.read() >= 0) { /* wait for disconnect */ }
                }
            } catch (_: IOException) {
                // A disconnected guest releases its request just like an explicit close.
            } finally {
                if (connections.decrementAndGet() == 0) onChanged()
            }
        }
    }
}
