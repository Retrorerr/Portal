package app.polarbear

import android.net.LocalServerSocket
import android.net.LocalSocket
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.util.Log
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject
import java.io.IOException
import kotlin.concurrent.thread

/**
 * The Portal app inside Linux (`portal-app`, and `portal-menu` from a shell)
 * talks to Portal here: one request line per connection, one JSON reply line.
 * It reads Portal's state (updates, workspaces, settings), changes settings,
 * and opens what only Portal can show over the desktop. This is how every
 * function of the veil and the capsule stays reachable with both hidden.
 *
 * Requests: a bare word (`menu`, `keyboard`, `settings`, `game`, `screen`,
 * `files`) or JSON: `{"get":"state"}`, `{"set":<key>,"value":<v>}`,
 * `{"open":<target>}`, `{"switch":<workspace id>}`.
 */
internal class PortalControl(private val host: PortalActivity) {
    private val main = Handler(Looper.getMainLooper())
    private val scope = MainScope()

    fun start() {
        // The desktop launcher passes the same per-process name to the guest.
        val server = try {
            LocalServerSocket("portal-control.${Process.myPid()}")
        } catch (error: IOException) {
            Log.w(TAG, "Could not listen for the Portal app in Linux", error)
            return
        }
        // Portal hosts one Activity per app process. Its exit closes the listener.
        thread(name = "portal-control-listener", isDaemon = true) {
            try {
                server.use {
                    while (true) {
                        val socket = server.accept()
                        thread(name = "portal-control-request", isDaemon = true) { serve(socket) }
                    }
                }
            } catch (error: IOException) {
                Log.w(TAG, "Portal app listener stopped", error)
            }
        }
    }

    private fun serve(socket: LocalSocket) {
        socket.use { respond(it) }
    }

    private fun respond(sock: LocalSocket) {
        val fromGuest = try {
            sock.peerCredentials.uid == Process.myUid()
        } catch (_: IOException) {
            false
        }
        if (!fromGuest) return
        val request = try {
            sock.soTimeout = 3000
            readLine(sock)
        } catch (_: IOException) {
            return
        } ?: return
        val reply = try {
            onMain { handle(request) }
        } catch (error: Exception) {
            Log.w(TAG, "Portal app request failed: $request", error)
            JSONObject().put("ok", false).put("error", error.message ?: "failed")
        }
        try {
            sock.outputStream.apply {
                write((reply.toString() + "\n").toByteArray(Charsets.UTF_8))
                flush()
            }
        } catch (_: IOException) {
            // The app went away; nothing to tell it.
        }
    }

    private fun readLine(sock: LocalSocket): String? {
        val bytes = ByteArray(4096)
        var length = 0
        val input = sock.inputStream
        while (length < bytes.size) {
            val read = input.read(bytes, length, bytes.size - length)
            if (read < 0) break
            val start = length
            length += read
            if ((start until length).any { bytes[it] == '\n'.code.toByte() }) break
        }
        if (length == 0) return null
        return String(bytes, 0, length, Charsets.UTF_8).substringBefore('\n').trim()
    }

    private fun <T> onMain(block: () -> T): T {
        if (Looper.myLooper() == Looper.getMainLooper()) return block()
        return dispatchControl(main::post, main::removeCallbacks, 5000, block)
    }

    /** Main thread. */
    private fun handle(request: String): JSONObject {
        if (!request.startsWith("{")) {
            Log.i(TAG, "Portal app asked for '$request'")
            return reply(open(request))
        }
        val json = JSONObject(request)
        when {
            json.has("get") -> return state()
            json.has("set") -> {
                set(json.getString("set"), json.get("value"))
                return state()
            }
            json.has("open") -> {
                Log.i(TAG, "Portal app opens '${json.getString("open")}'")
                return reply(open(json.getString("open")))
            }
            json.has("switch") -> return reply(switchWorkspace(json.getString("switch")))
        }
        return reply("Unknown request")
    }

    private fun reply(error: String?): JSONObject =
        if (error == null) JSONObject().put("ok", true) else JSONObject().put("ok", false).put("error", error)

    /** Opens what only Portal can show; null when done, else why not. */
    private fun open(target: String): String? {
        if (!ComposeOverlay.desktopIsReady()) return "The desktop is still starting"
        when (target) {
            "menu", "" -> TouchControls.openPage(UtilityPage.Menu)
            "keyboard" -> TouchControls.openPage(UtilityPage.Keyboard)
            "settings" -> TouchControls.openPage(UtilityPage.Settings)
            "game" -> TouchControls.openPage(UtilityPage.Gaming)
            // The Portal screen (the veil), as Ctrl+Alt+P opens it.
            "screen" -> panel(null)
            "updates" -> {
                panel(null)
                ComposeOverlay.updatesRequest.value = true
            }
            "files" -> {
                TouchControls.closeUtilityMenu()
                SessionControls.requestFiles(host)
            }
            "workspaces" -> panel("workspaces")
            "workspace-settings" -> panel(app.polarbear.setup.WORKSPACE_SETTINGS_PANEL)
            "report" -> {
                PortalReport.graphicsSnapshot()
                panel("report")
            }
            else -> return "Unknown target '$target'"
        }
        return null
    }

    private fun panel(name: String?) {
        TouchControls.closeUtilityMenu()
        SessionControls.requestPanel(host, name)
    }

    /**
     * The Workspaces card's own switch, with the Portal screen up: it says
     * "Opening …" while the desktop restarts and lifts onto the new one.
     */
    private fun switchWorkspace(id: String): String? {
        val target = Workspaces.state.value.workspaces.firstOrNull { it.id == id } ?: return "No such workspace"
        if (id == Workspaces.state.value.active) return null
        // Setting a workspace up restarts Portal into its installer: the card asks first.
        if (target.needsSetup) return open("workspaces")
        if (!host.hasWindowFocus() || !ComposeOverlay.desktopIsReady()) return "The desktop is unavailable"
        if (!ComposeOverlay.isShowing()) SessionControls.requestPanel(host, "workspaces")
        else ComposeOverlay.activePanel = "workspaces"
        val stillOpen = ComposeOverlay.workspaceSwitchGuard() ?: return "Could not open Workspaces"
        scope.launch {
            // Let the screen come up before the desktop goes away under it.
            delay(350)
            if (stillOpen() && Workspaces.switchTo(host, id, host.desktopSurface(), stillOpen)) {
                delay(450)
                if (ComposeOverlay.activePanel == "workspaces") ComposeOverlay.activePanel = null
            }
        }
        return null
    }

    private fun set(key: String, value: Any) {
        val on = value == true || value == "true"
        when (key) {
            "hideCursor" -> host.setHideAndroidCursor(on)
            "androidScreenTimeout" -> host.setAndroidScreenTimeoutEnabled(on)
            "portalKeyboard" -> host.setPortalKeyboardEnabled(on)
            "lowLatencyAudio" -> host.setLowLatencyAudioEnabled(on)
            "openStraightToDesktop" -> host.setOpenStraightToDesktop(on)
            "hideCapsule" -> host.setCapsuleHidden(on)
            "functionKeys" -> FunctionKeyModifier.entries.firstOrNull { it.name == value }
                ?.let(host::selectFunctionKeyModifier)
                ?: throw IllegalArgumentException("Unknown function key modifier '$value'")
            else -> throw IllegalArgumentException("Unknown setting '$key'")
        }
    }

    /** Main thread: everything the app shows. */
    private fun state(): JSONObject {
        val settings = JSONObject()
            .put("hideCursor", host.androidCursorHidden)
            .put("androidScreenTimeout", host.useAndroidScreenTimeout)
            .put("portalKeyboard", host.usePortalKeyboard)
            .put("lowLatencyAudio", host.lowLatencyAudio)
            .put("openStraightToDesktop", host.openStraightToDesktop)
            .put("hideCapsule", host.capsuleHidden)
            .put("functionKeys", host.functionKeyModifier.name)
        val functionKeys = JSONArray()
        FunctionKeyModifier.entries.forEach {
            functionKeys.put(JSONObject().put("id", it.name).put("label", it.label))
        }

        val update = ComposeOverlay.currentSystemUpdate()
        val components = JSONArray()
        update.components.forEach {
            components.put(JSONObject().put("kind", it.kind).put("title", it.title).put("detail", it.detail))
        }
        val packages = JSONArray()
        update.packages.take(40).forEach {
            packages.put(JSONObject().put("name", it.name).put("security", it.security))
        }
        val updates = JSONObject()
            .put("count", update.count)
            .put("packages", update.total)
            .put("security", update.security)
            .put("running", update.running)
            .put("progress", update.progress)
            .put("message", update.message)
            .put("components", components)
            .put("packageList", packages)

        val spaces = Workspaces.state.value
        val list = JSONArray()
        spaces.workspaces.forEach {
            list.put(
                JSONObject()
                    .put("id", it.id)
                    .put("name", it.name)
                    .put("distro", it.distroLabel)
                    .put("needsSetup", it.needsSetup)
                    .put("lastUsed", it.lastUsedUnix)
                    .put("active", it.id == spaces.active),
            )
        }
        val workspaces = JSONObject()
            .put("active", spaces.active)
            .put("switching", spaces.switching ?: Workspaces.opening.value ?: JSONObject.NULL)
            .put("error", spaces.error ?: JSONObject.NULL)
            .put("items", list)

        val version = try {
            host.packageManager.getPackageInfo(host.packageName, 0).versionName
        } catch (_: Exception) {
            null
        }
        return JSONObject()
            .put("ok", true)
            .put("version", version ?: "")
            .put("transfers", FileTransfers.activeCount)
            .put("settings", settings)
            .put("functionKeyOptions", functionKeys)
            .put("updates", updates)
            .put("workspaces", workspaces)
    }

    private companion object {
        const val TAG = "PortalControl"
    }
}
