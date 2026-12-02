package app.polarbear

import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.FrameLayout
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.min
import androidx.compose.ui.unit.sp
import androidx.lifecycle.findViewTreeLifecycleOwner
import androidx.lifecycle.setViewTreeLifecycleOwner
import androidx.savedstate.findViewTreeSavedStateRegistryOwner
import androidx.savedstate.setViewTreeSavedStateRegistryOwner
import app.polarbear.setup.AppearanceMode
import app.polarbear.setup.PortalPalette
import app.polarbear.setup.PortalTheme
import app.polarbear.setup.components.PortalEmphasized
import app.polarbear.setup.components.PortalEmphasizedAccelerate
import app.polarbear.setup.components.PortalFrostStyle
import app.polarbear.setup.components.recordUtilityFrost
import app.polarbear.setup.components.rememberUtilityFrost
import app.polarbear.setup.components.utilityFrost
import app.polarbear.setup.resolvePalette
import java.lang.ref.WeakReference

/**
 * The F1–F12 row shown on the desktop while the physical function-key layer
 * key is held: you can see the number row is F keys and which one the desktop
 * just got. It leaves the moment the layer key is let go.
 *
 * It is a utility surface like the Portal pill: the same frosted desktop
 * sample under the same tint, gradient, border and shadow, sampled only while
 * it shows and only for its own bounds. Native code decides what each key
 * does (function_keys.rs) and calls [update] from whichever thread the key
 * arrived on; this only draws it. It never takes focus or touches.
 */
internal object FunctionKeyStrip {
    private val main = Handler(Looper.getMainLooper())
    private var host = WeakReference<PortalActivity>(null)
    private var view: ComposeView? = null

    /** Whether the layer key is held. */
    private var held by mutableStateOf(false)
    /** The F keys (1…12) the desktop holds down from the layer right now. */
    private val down = mutableStateListOf<Int>()

    fun attach(activity: PortalActivity) {
        host = WeakReference(activity)
        nativeAttach()
    }

    /** Any thread: the layer's state after one key, from native code. */
    @JvmStatic
    fun update(held: Boolean, functionKey: Int, pressed: Boolean) {
        main.post { apply(held, functionKey, pressed) }
    }

    /** The window lost the keyboard: the layer can't be held for it any more. */
    fun hide() {
        apply(held = false, functionKey = 0, pressed = false)
        // Native code sends only changes; it must show the strip again on
        // the next hold.
        nativeHidden()
    }

    private fun apply(held: Boolean, functionKey: Int, pressed: Boolean) {
        if (held) attachTo(host.get() ?: return)
        if (held && !this.held) down.clear()
        this.held = held
        if (functionKey in 1..12) {
            if (pressed) { if (functionKey !in down) down.add(functionKey) } else down.remove(functionKey)
        }
        if (!held) down.clear()
    }

    /** Puts the strip on the window the desktop is drawn in (the monitor's while presented). */
    private fun attachTo(activity: PortalActivity) {
        val parent = activity.keyStripHost()
        if (view?.parent === parent) return
        view?.let { (it.parent as? ViewGroup)?.removeView(it) }
        // Compose looks the lifecycle up from the window's root, and a
        // Presentation is a plain Dialog without one: lend it the activity's.
        val root = parent.rootView
        if (root.findViewTreeLifecycleOwner() == null) root.setViewTreeLifecycleOwner(activity)
        if (root.findViewTreeSavedStateRegistryOwner() == null) root.setViewTreeSavedStateRegistryOwner(activity)
        val strip = ComposeView(parent.context).apply {
            isFocusable = false
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS
            setContent { PortalTheme { Strip() } }
        }
        parent.addView(strip, FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.BOTTOM))
        view = strip
    }

    @Composable
    private fun Strip() {
        val palette = resolvePalette(AppearanceMode.System)
        val presence = remember { Animatable(0f) }
        val shown = held
        LaunchedEffect(shown) {
            if (shown) presence.animateTo(1f, spring(dampingRatio = 0.88f, stiffness = 520f))
            else presence.animateTo(0f, tween(160, easing = PortalEmphasizedAccelerate))
        }
        val visible by remember { derivedStateOf { held || presence.value > 0f } }
        // Sample the desktop only while the strip is on screen, and only its bounds.
        var bounds by remember { mutableStateOf<Rect?>(null) }
        val frost = rememberUtilityFrost(visible, crop = { bounds }, moving = { false }, parked = { false })
        val hasFrost by remember(frost) { derivedStateOf { frost.current != null } }
        val surfaceBase by animateColorAsState(
            palette.background.copy(alpha = if (hasFrost) PortalFrostStyle.tint(palette.isDark) else 0.96f),
            tween(320, easing = PortalEmphasized), label = "key strip glass tint")
        if (!visible) return
        BoxWithConstraints(
            Modifier.fillMaxWidth().recordUtilityFrost(frost).padding(bottom = 72.dp).clearAndSetSemantics {},
            contentAlignment = Alignment.BottomCenter,
        ) {
            val gap = 6.dp
            val pad = 10.dp
            val keyWidth = min(52.dp, (maxWidth - 32.dp - pad * 2 - gap * 11) / 12)
            val shape = RoundedCornerShape(24.dp)
            Row(
                Modifier
                    // Untransformed bounds: the sample covers the settled strip.
                    .onGloballyPositioned { bounds = it.boundsInRoot() }
                    .graphicsLayer {
                        // Read in the layer, so the motion never recomposes the keys.
                        val p = presence.value
                        alpha = p.coerceIn(0f, 1f)
                        val scale = 0.94f + 0.06f * p
                        scaleX = scale; scaleY = scale
                        translationY = (1f - p) * 10.dp.toPx()
                        transformOrigin = TransformOrigin(0.5f, 1f)
                        shadowElevation = 12.dp.toPx()
                        this.shape = shape; clip = true
                        ambientShadowColor = palette.pillShadow; spotShadowColor = palette.pillShadow
                    }
                    .utilityFrost(frost).background(surfaceBase)
                    .drawBehind { drawRect(Brush.verticalGradient(listOf(palette.surfaceTop, palette.surfaceBottom))) }
                    .border(1.dp, palette.surfaceBorder, shape)
                    .padding(pad),
                horizontalArrangement = Arrangement.spacedBy(gap),
            ) {
                for (number in 1..12) Key(number, number in down, keyWidth, palette)
            }
        }
    }

    private val digits = arrayOf("1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "-", "=")

    /** One F key, styled as the Portal keyboard's keys: a pressed one sinks and takes the accent edge. */
    @Composable
    private fun Key(number: Int, pressed: Boolean, width: Dp, palette: PortalPalette) {
        val travel by animateFloatAsState(if (pressed) 1f else 0f, spring(dampingRatio = 1f, stiffness = 900f), label = "F key travel")
        val fill by animateColorAsState(if (pressed) palette.selectionHighlight else palette.surfaceTop,
            tween(100, easing = PortalEmphasized), label = "F key fill")
        val edge by animateColorAsState(if (pressed) palette.accent else palette.surfaceBorder,
            tween(100, easing = PortalEmphasized), label = "F key edge")
        val shape = RoundedCornerShape(10.dp)
        Box(
            Modifier.width(width).height(48.dp)
                .graphicsLayer { scaleX = 1f - 0.045f * travel; scaleY = scaleX; translationY = travel * 1.dp.toPx() }
                .clip(shape).background(fill).border(1.dp, edge, shape),
            contentAlignment = Alignment.Center,
        ) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Text("F$number", color = palette.textPrimary, fontSize = 14.sp, fontWeight = FontWeight.Medium, maxLines = 1, softWrap = false)
                Text(digits[number - 1], color = palette.textMuted, fontSize = 11.sp, maxLines = 1, softWrap = false)
            }
        }
    }

    @JvmStatic private external fun nativeAttach()
    @JvmStatic private external fun nativeHidden()
}
