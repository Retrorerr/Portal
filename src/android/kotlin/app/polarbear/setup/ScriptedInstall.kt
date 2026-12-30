package app.polarbear.setup

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.polarbear.ComposeOverlay
import kotlinx.coroutines.delay

/**
 * Debug preview: an install that only plays its part. The native messages at
 * roughly real proportions, about a minute end to end, with Pause and Cancel.
 */
internal class ScriptedInstall {
    /** Null while nothing plays. */
    var state by mutableStateOf<ComposeOverlay.InstallUiState?>(null)
        private set
    var pace by mutableStateOf(ComposeOverlay.InstallPace())
        private set

    /** Counts starts; 0 before the first and after a cancel. */
    var run by mutableIntStateOf(0)
        private set
    var desktopReady by mutableStateOf(false)
        private set
    private var paused = false
    private var elapsed = 0L

    fun start() {
        run++
    }

    fun pause() {
        paused = true
        state = state?.copy(phase = "Paused")
    }

    fun resume() {
        paused = false
        state = state?.copy(phase = "Installing")
    }

    fun cancel() {
        paused = false
        elapsed = 0L
        run = 0
        state = null
        pace = ComposeOverlay.InstallPace()
    }

    private suspend fun wait(millis: Long) {
        var left = millis
        while (left > 0L || paused) {
            delay(TICK_MS)
            if (paused) continue
            left -= TICK_MS
            elapsed += TICK_MS
            pace = ComposeOverlay.InstallPace((elapsed / LENGTH_MS).coerceAtMost(0.99f), stoppable = true)
        }
    }

    private fun show(progress: Int, message: String, error: String? = null, complete: Boolean = false) {
        state = ComposeOverlay.InstallUiState(if (error != null) "Failed" else "Installing", progress, message, error, complete)
    }

    /** [fail] stops during setup as a dropped connection would; the next run carries on from there. */
    suspend fun play(fail: Boolean) {
        if (run == 1) {
            show(5, "Downloading Debian runtime…")
            wait(900)
            for (mib in 0..920 step 23) {
                show(5 + mib * 40 / 920, "Downloading Debian runtime: $mib / 920 MiB")
                wait(300)
            }
            show(45, "Debian runtime download complete; checking it…")
            wait(1_200)
            for (entries in 101_888..146_417 step 1_731) {
                show(55, "Extracting Debian runtime: $entries entries")
                wait(400)
            }
            show(70, "Debian runtime committed; configuring Portal…")
            wait(800)
            show(75, "Configuring Portal (mesa-kgsl-layer)")
            wait(1_400)
            show(84, "Configuring Portal (desktop-login)")
            wait(2_600)
            if (fail) {
                show(84, "Configuring Portal (desktop-login)", error = "Portal lost its internet connection. Check it and tap Try again.")
                return
            }
        } else {
            show(84, "Configuring Portal (desktop-login)")
            wait(2_000)
        }
        show(85, "Installing optional apps: refreshing package lists")
        wait(1_600)
        val apps = listOf("GIMP", "VLC", "Steam")
        apps.forEachIndexed { index, name ->
            for (step in 0..5) {
                show(85 + index * 3 + step / 3, "Installing optional app ${index + 1} of ${apps.size}: $name (downloading)")
                wait(400)
            }
            for (step in 0..3) {
                show(87 + index * 3, "Installing optional app ${index + 1} of ${apps.size}: $name (installing)")
                wait(400)
            }
        }
        for (mb in 0..310 step 31) {
            show(94 + mb / 160, "Downloading Steam client: $mb / 310 MB")
            wait(300)
        }
        show(96, "Configuring Portal (desktop-login)")
        wait(1_000)
        pace = pace.copy(stoppable = false)
        show(99, "Applying your appearance and display size…")
        delay(2_200)
        pace = ComposeOverlay.InstallPace(1f)
        show(100, "Portal is ready", complete = true)
        delay(2_400)
        desktopReady = true
    }

    private companion object {
        const val TICK_MS = 100L
        /** What [play] waits in all. */
        const val LENGTH_MS = 48_000f
    }
}
