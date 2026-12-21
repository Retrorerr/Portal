package app.polarbear.setup.components

// Desktop app icons shown by setup. The artwork is the exact icon each app
// shows inside Portal's Plasma: Breeze for KDE apps, the upstream hicolor
// icon for the rest (res/drawable-nodpi/portal_app_*.png, 144px).
//
// Icons decode off the main thread as soon as setup composes, so the picker
// never decodes on its first expansion. Resolved by name, like ps_noise, so
// no generated R class is involved.

import android.graphics.BitmapFactory
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.State
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** An app that ships in every Portal install. */
@Immutable
data class IncludedApp(val id: String, val name: String)

val INCLUDED_APPS = listOf(
    IncludedApp("firefox", "Firefox"),
    IncludedApp("dolphin", "Dolphin files"),
    IncludedApp("konsole", "Konsole terminal"),
    IncludedApp("kate", "Kate text editor"),
    IncludedApp("okular", "Okular documents"),
    IncludedApp("gwenview", "Gwenview images"),
    IncludedApp("ark", "Ark archives"),
    IncludedApp("kcalc", "KCalc calculator"),
    IncludedApp("systemsettings", "System Settings"),
)

val ARCH_INCLUDED_APPS = listOf(
    IncludedApp("konsole", "Konsole terminal"),
    IncludedApp("dolphin", "Dolphin files"),
    IncludedApp("ark", "Ark archives"),
    IncludedApp("kate", "Kate text editor"),
    IncludedApp("spectacle", "Spectacle screenshots"),
    IncludedApp("firefox", "Firefox"),
    IncludedApp("systemsettings", "System Settings"),
)

// 144px icons, few enough to keep: a panel opened again has them at once.
private val decodedIcons = ConcurrentHashMap<String, ImageBitmap>()

/** Every setup icon by app id; fills in once decoded (only known icons until then). */
@Composable
fun rememberAppIcons(ids: List<String>): State<Map<String, ImageBitmap>> {
    val context = LocalContext.current.applicationContext
    val known = remember(ids) { ids.mapNotNull { id -> decodedIcons[id]?.let { id to it } }.toMap() }
    return produceState(initialValue = known, ids) {
        value = withContext(Dispatchers.IO) {
            val resources = context.resources
            ids.mapNotNull { id ->
                decodedIcons[id]?.let { return@mapNotNull id to it }
                val resId = resources.getIdentifier("portal_app_$id", "drawable", context.packageName)
                if (resId == 0) return@mapNotNull null
                val bitmap = BitmapFactory.decodeResource(resources, resId) ?: return@mapNotNull null
                // Upload ahead of first draw, not during an animation frame.
                bitmap.prepareToDraw()
                id to bitmap.asImageBitmap().also { decodedIcons[id] = it }
            }.toMap()
        }
    }
}
