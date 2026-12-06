package app.polarbear.setup.components

import android.graphics.Bitmap
import android.graphics.Rect as AndroidRect
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.PixelCopy
import androidx.compose.runtime.*
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.BlurEffect
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.TileMode
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.unit.IntSize
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlin.coroutines.resume
import kotlin.math.ceil
import kotlin.math.floor

private const val FROST_SCALE = PortalFrostStyle.SnapshotDivisor
private const val FROST_RADIUS = PortalFrostStyle.StrongBlur
private val CAPTURE_PADDING = (FROST_RADIUS * FROST_SCALE * 3).toInt()

internal data class UtilityFrostFrame(val image: ImageBitmap, val region: Rect)
private data class FrostTransform(val origin: Offset, val sx: Float, val sy: Float)

/** Cheap sparse fingerprint used only when native frame counter is unavailable (0L). */
private fun sparseBitmapHash(bitmap: Bitmap): Long {
    val w = bitmap.width
    val h = bitmap.height
    var hash = w.toLong() * 31L + h.toLong()
    val stepX = (w / 6).coerceAtLeast(1)
    val stepY = (h / 6).coerceAtLeast(1)
    var y = stepY / 2
    while (y < h) {
        var x = stepX / 2
        while (x < w) {
            hash = hash * 1315423911L + bitmap.getPixel(x, y).toLong()
            x += stepX
        }
        y += stepY
    }
    return hash
}

/** One desktop sample and two reusable blur layers shared by all utility surfaces. */
@Stable
internal class UtilityFrost(
    private val previousLayer: GraphicsLayer,
    private val currentLayer: GraphicsLayer,
) {
    var previous by mutableStateOf<UtilityFrostFrame?>(null)
    var current by mutableStateOf<UtilityFrostFrame?>(null)
    var parkedOut by mutableStateOf(false)
    val blend = Animatable(1f)
    val visibility = Animatable(1f)
    private var recordedPrevious: UtilityFrostFrame? = null
    private var recordedCurrent: UtilityFrostFrame? = null
    private val blur = if (Build.VERSION.SDK_INT >= 31) BlurEffect(FROST_RADIUS, FROST_RADIUS, TileMode.Clamp) else null
    private val vibrancy = PortalFrostStyle.vibrancy

    fun clear() {
        previous = null
        current = null
        recordedPrevious = null
        recordedCurrent = null
        previousLayer.renderEffect = null
        currentLayer.renderEffect = null
    }

    fun record(scope: DrawScope) = with(scope) {
        previous?.let { frame ->
            if (recordedPrevious !== frame) {
                previousLayer.renderEffect = blur
                previousLayer.record(size = IntSize(frame.image.width, frame.image.height)) {
                    drawImage(frame.image, colorFilter = vibrancy)
                }
                recordedPrevious = frame
            }
        }
        current?.let { frame ->
            if (recordedCurrent !== frame) {
                currentLayer.renderEffect = blur
                currentLayer.record(size = IntSize(frame.image.width, frame.image.height)) {
                    drawImage(frame.image, colorFilter = vibrancy)
                }
                recordedCurrent = frame
            }
        }
        val vis = visibility.value
        previousLayer.alpha = vis
        currentLayer.alpha = (if (previous == null) 1f else blend.value) * vis
    }

    fun draw(scope: DrawScope, origin: Offset, sx: Float, sy: Float) = with(scope) {
        if ((previous == null && current == null) || sx < 0.01f || sy < 0.01f) return@with
        fun drawFrame(frame: UtilityFrostFrame?, layer: GraphicsLayer) {
            if (frame == null) return
            translate((frame.region.left - origin.x) / sx, (frame.region.top - origin.y) / sy) {
                scale(frame.region.width / frame.image.width / sx, frame.region.height / frame.image.height / sy, Offset.Zero) {
                    // Never extend a stale cropped sample across newly exposed pixels.
                    clipRect(0f, 0f, frame.image.width.toFloat(), frame.image.height.toFloat()) { drawLayer(layer) }
                }
            }
        }
        clipRect {
            drawFrame(previous, previousLayer)
            drawFrame(current, currentLayer)
        }
    }
}

/**
 * Capture actual rendered windows, with a small crop while the edge tab is stationary. Once the
 * edge tab parks, dissolve and drop the frost completely so an idle or parked pill incurs zero
 * PixelCopy, blur or Compose frame work. Unparking or moving wakes the sampler at once.
 */
@Composable
internal fun rememberUtilityFrost(active: Boolean, crop: () -> Rect?, moving: () -> Boolean, parked: () -> Boolean): UtilityFrost {
    val view = LocalView.current
    val resumed by rememberIsResumed()
    val requestedCrop by rememberUpdatedState(crop)
    val movingNow by rememberUpdatedState(moving)
    val parkedNow by rememberUpdatedState(parked)
    val frame = remember { mutableStateOf<UtilityFrostFrame?>(null) }
    val oldLayer = rememberGraphicsLayer()
    val newLayer = rememberGraphicsLayer()
    val frost = remember { UtilityFrost(oldLayer, newLayer) }
    LaunchedEffect(active, resumed) {
        if (!active || Build.VERSION.SDK_INT < 31) {
            frame.value = null
            frost.parkedOut = false
            frost.visibility.snapTo(1f)
            frost.clear()
            return@LaunchedEffect
        }
        if (!resumed) return@LaunchedEffect
        val surface = findDesktopSurface(view.rootView) ?: return@LaunchedEffect
        val handler = Handler(Looper.getMainLooper())
        // Triple-buffered so a 32 ms PixelCopy never overwrites a bitmap still crossfading in frost.previous.
        val buffers = arrayOfNulls<Bitmap>(3)
        var index = 0
        var lastHash = 0L
        var hasLastHash = false
        var lastRegion: Rect? = null
        var lastCrop: Rect? = null
        var lastWidth = -1
        var lastHeight = -1
        var lastDx = 0
        var lastDy = 0
        var hasGeometry = false
        var sampledFrames = 0L
        val sourceOrigin = IntArray(2)
        val rootOrigin = IntArray(2)
        val sourceRect = AndroidRect()
        // Ticks and state changes arrive on one conflated channel: a
        // withTimeoutOrNull + snapshotFlow per tick threw and unwound a
        // timeout exception and rebuilt a snapshot observer three times a
        // second on an idle desktop.
        val wake = Channel<Unit>(Channel.CONFLATED)
        // Rotation, window and surface resizes all relayout these views, so an
        // open surface learns of new geometry without polling for it.
        val relayout = android.view.View.OnLayoutChangeListener { _, l, t, r, b, ol, ot, or, ob ->
            if ((l != ol || t != ot || r != or || b != ob) && !parkedNow()) wake.trySend(Unit)
        }
        val root = view.rootView
        root.addOnLayoutChangeListener(relayout)
        surface.addOnLayoutChangeListener(relayout)
        launch {
            try { awaitCancellation() } finally {
                root.removeOnLayoutChangeListener(relayout)
                surface.removeOnLayoutChangeListener(relayout)
            }
        }
        launch {
            var previous: Pair<Boolean, Boolean>? = null
            snapshotFlow { movingNow() to parkedNow() }.collectLatest { state ->
                val last = previous
                previous = state
                if (state.second) {
                    // Dissolve and drop the frost layer completely while the edge pill is parked:
                    // zero PixelCopy, zero RenderEffect blur and zero Android Compose frames.
                    frost.parkedOut = true
                    if (frost.current != null || frost.previous != null) {
                        frost.visibility.animateTo(0f, tween(320, easing = PortalEmphasized))
                        frame.value = null
                        frost.clear()
                    } else {
                        frost.visibility.snapTo(0f)
                    }
                    hasGeometry = false
                    hasLastHash = false
                    lastRegion = null
                    return@collectLatest
                }
                frost.parkedOut = false
                if (frost.current == null && frost.previous == null) {
                    frost.visibility.snapTo(1f)
                } else if (frost.visibility.value < 1f) {
                    launch { frost.visibility.animateTo(1f, tween(220, easing = PortalEmphasizedDecelerate)) }
                }
                // Wake at once when motion ends or the tab wakes from parked. Starting
                // motion waits for its first tick: the cropped sample's padding covers
                // those frames, and the full copy stays off the frame that starts a drag.
                if (last != null && !state.first && (last.first || last.second)) wake.trySend(Unit)
                // Moving content refreshes at 30 Hz and an open/active surface every 300 ms.
                val interval = if (state.first) 32L else 300L
                while (true) { delay(interval); wake.trySend(Unit) }
            }
        }
        while (isActive) {
            if (!parkedNow()) {
                val width = surface.width
                val height = surface.height
                surface.getLocationInWindow(sourceOrigin)
                view.getLocationInWindow(rootOrigin)
                val dx = sourceOrigin[0] - rootOrigin[0]
                val dy = sourceOrigin[1] - rootOrigin[1]
                val wanted = requestedCrop()
                val geometryChanged = !hasGeometry || wanted != lastCrop || width != lastWidth ||
                    height != lastHeight || dx != lastDx || dy != lastDy
                // Copy only once the desktop presented a new frame: PixelCopy runs
                // on the UI's RenderThread, and 30 full-desktop copies a second
                // over a still desktop delayed the dragged control's own frames.
                // An unknown count (0) samples on every tick as before.
                val frames = app.polarbear.SessionControls.desktopFrames()
                val changed = frames == 0L || frames != sampledFrames
                val due = geometryChanged || changed
                if (wanted == null) {
                    sourceRect.set(0, 0, width, height)
                } else {
                    sourceRect.set(
                        floor(wanted.left - dx - CAPTURE_PADDING).toInt().coerceIn(0, width.coerceAtLeast(0)),
                        floor(wanted.top - dy - CAPTURE_PADDING).toInt().coerceIn(0, height.coerceAtLeast(0)),
                        ceil(wanted.right - dx + CAPTURE_PADDING).toInt().coerceIn(0, width.coerceAtLeast(0)),
                        ceil(wanted.bottom - dy + CAPTURE_PADDING).toInt().coerceIn(0, height.coerceAtLeast(0)),
                    )
                }
                if (due && sourceRect.width() >= FROST_SCALE * 2 && sourceRect.height() >= FROST_SCALE * 2 && surface.holder.surface?.isValid == true) {
                    val w = (sourceRect.width() / FROST_SCALE).coerceAtLeast(2)
                    val h = (sourceRect.height() / FROST_SCALE).coerceAtLeast(2)
                    val bitmap = buffers[index]?.takeIf { it.width == w && it.height == h }
                        ?: Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888).also { buffers[index] = it }
                    val result = suspendCancellableCoroutine { continuation ->
                        try {
                            PixelCopy.request(surface, sourceRect, bitmap, {
                                if (continuation.isActive) continuation.resume(it)
                            }, handler)
                        } catch (_: IllegalArgumentException) {
                            if (continuation.isActive) continuation.resume(PixelCopy.ERROR_SOURCE_INVALID)
                        } catch (_: IllegalStateException) {
                            if (continuation.isActive) continuation.resume(PixelCopy.ERROR_SOURCE_INVALID)
                        }
                    }
                    if (result == PixelCopy.SUCCESS && !parkedNow()) {
                        // Read before the copy: a frame queued meanwhile copies again.
                        lastCrop = wanted; lastWidth = width; lastHeight = height; lastDx = dx; lastDy = dy; hasGeometry = true
                        sampledFrames = frames
                        val region = Rect(
                            (sourceRect.left + dx).toFloat(),
                            (sourceRect.top + dy).toFloat(),
                            (sourceRect.right + dx).toFloat(),
                            (sourceRect.bottom + dy).toFloat(),
                        )
                        // Avoid full-bitmap CPU pixel scans on the UI thread: when native frame
                        // count is active, a new frame already implies new pixels; otherwise use
                        // a 36-point sparse fingerprint.
                        val pixelsDiffer = if (frames > 0L) {
                            true
                        } else {
                            val hVal = sparseBitmapHash(bitmap)
                            val diff = !hasLastHash || hVal != lastHash
                            lastHash = hVal
                            hasLastHash = true
                            diff
                        }
                        if (lastRegion != region || pixelsDiffer) {
                            bitmap.prepareToDraw()
                            frame.value = UtilityFrostFrame(bitmap.asImageBitmap(), region)
                            lastRegion = region
                            index = (index + 1) % buffers.size
                        }
                    }
                    // A transient PixelCopy failure must not flash away the glass.
                    // Keep the last successful sample and retry on the next tick.
                }
            }
            wake.receive()
        }
    }
    LaunchedEffect(frost) {
        snapshotFlow { frame.value }.collectLatest { next ->
            val outgoing = frost.current
            val fade = next != null && outgoing != null && !movingNow()
            frost.previous = if (fade) outgoing else null
            frost.current = next
            frost.blend.snapTo(if (fade) 0f else 1f)
            if (fade) { frost.blend.animateTo(1f, tween(100)); frost.previous = null }
        }
    }
    return frost
}

internal fun Modifier.recordUtilityFrost(frost: UtilityFrost) = drawWithContent {
    frost.record(this)
    drawContent()
}

@Composable
internal fun Modifier.utilityFrost(frost: UtilityFrost): Modifier {
    var transform by remember { mutableStateOf<FrostTransform?>(null) }
    return onGloballyPositioned { coordinates ->
        val origin = coordinates.localToRoot(Offset.Zero)
        transform = FrostTransform(origin, coordinates.localToRoot(Offset(1f,0f)).x-origin.x,
            coordinates.localToRoot(Offset(0f,1f)).y-origin.y)
    }.drawWithContent {
        // Placement alone reuses a layer's display list. Observing the
        // transform invalidates just this draw when a floating surface moves.
        transform?.let { frost.draw(this,it.origin,it.sx,it.sy) }
        drawContent()
    }
}
