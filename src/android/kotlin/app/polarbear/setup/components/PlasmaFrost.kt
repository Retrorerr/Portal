package app.polarbear.setup.components

// Frosted glass over the live desktop.
//
// The veil is a View above the native SurfaceView in the same window, so no
// View-side blur can reach the desktop's pixels: RenderEffect only filters a
// view's own content, and window blur-behind would need a second window.
// Instead Portal reads the SurfaceView's latest buffer with PixelCopy at 1/6
// resolution, a few times a second, and draws that copy inside the veil,
// blurred and counter-translated so it stays registered to the real desktop
// while the veil slides. The copy never includes the overlay itself.
//
// Blur is progressive: a strong frost across the body of the veil thins to
// a light frost over a band above the leading edge, where the veil's own
// alpha feather then hands off to the sharp live desktop. As the veil lifts,
// the whole glass thaws toward the light frost.

import android.graphics.Bitmap
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.PixelCopy
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.BlurEffect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.TileMode
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.layer.CompositingStrategy
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.isActive
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.coroutines.resume
import kotlin.math.abs
import kotlin.math.roundToInt

private const val TAG = "PortalFrost"
private const val REFRESH_MS = 140L

private class PlasmaBlurCache(
    var recordedImage: ImageBitmap? = null,
    var recordedSize: IntSize = IntSize.Zero,
    var maskedImage: ImageBitmap? = null,
    var maskedSize: IntSize = IntSize.Zero,
    var maskedThaw: Float = Float.NaN,
    var maskedEdge: Float = Float.NaN,
    var maskedBandTop: Float = Float.NaN,
)

/**
 * A low-resolution live copy of the native desktop, refreshed while [active].
 * Null until the first successful copy (e.g. no desktop frame yet). When
 * [holdLast] is true and [active] turns false, polling pauses while keeping
 * the last good frame intact so transitions can crossfade off it cleanly.
 */
@Composable
fun rememberPlasmaSnapshot(active: Boolean, holdLast: Boolean = false): State<ImageBitmap?> {
    val view = LocalView.current
    val resumed by rememberIsResumed()
    val snapshot = remember { mutableStateOf<ImageBitmap?>(null) }
    LaunchedEffect(active, holdLast, resumed) {
        if (!active) {
            if (!holdLast) snapshot.value = null
            return@LaunchedEffect
        }
        if (!resumed) return@LaunchedEffect
        val surface = findDesktopSurface(view.rootView)
        if (surface == null) {
            Log.w(TAG, "desktop SurfaceView not found; veil stays untinted")
            return@LaunchedEffect
        }
        val handler = Handler(Looper.getMainLooper())
        // Double-buffered: PixelCopy writes one bitmap while the other is drawn.
        val buffers = arrayOfNulls<Bitmap>(2)
        var index = 0
        var failureLogged = false
        var firstLogged = false
        // A still desktop needs no new copy (see SessionControls.desktopFrames).
        var sampledFrames = -1L
        var sampledW = 0
        var sampledH = 0
        val layoutWake = Channel<Unit>(Channel.CONFLATED)
        val layoutListener = View.OnLayoutChangeListener { _, l, t, r, b, ol, ot, or_, ob ->
            if ((r - l) != (or_ - ol) || (b - t) != (ob - ot)) {
                layoutWake.trySend(Unit)
            }
        }
        surface.addOnLayoutChangeListener(layoutListener)
        try {
        while (isActive) {
            val width = surface.width / PortalFrostStyle.SnapshotDivisor
            val height = surface.height / PortalFrostStyle.SnapshotDivisor
            val frames = app.polarbear.SessionControls.desktopFrames()
            val unchanged = frames > 0L && frames == sampledFrames && width == sampledW && height == sampledH
            if (!unchanged && width >= 8 && height >= 8 && surface.holder.surface?.isValid == true) {
                val existing = buffers[index]
                val bitmap = if (existing != null && existing.width == width && existing.height == height) {
                    existing
                } else {
                    Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).also { buffers[index] = it }
                }
                val result = suspendCancellableCoroutine { continuation ->
                    try {
                        PixelCopy.request(surface, bitmap, { code ->
                            if (continuation.isActive) continuation.resume(code)
                        }, handler)
                    } catch (_: IllegalArgumentException) {
                        if (continuation.isActive) continuation.resume(PixelCopy.ERROR_SOURCE_INVALID)
                    } catch (_: IllegalStateException) {
                        if (continuation.isActive) continuation.resume(PixelCopy.ERROR_SOURCE_INVALID)
                    }
                }
                if (result == PixelCopy.SUCCESS) {
                    sampledFrames = frames
                    sampledW = width
                    sampledH = height
                    // A fresh wrapper per copy: HWUI re-uploads the texture.
                    bitmap.prepareToDraw()
                    snapshot.value = bitmap.asImageBitmap()
                    index = 1 - index
                    if (!firstLogged) {
                        firstLogged = true
                        Log.i(TAG, "live desktop frost active (${width}x$height)")
                    }
                } else if (!failureLogged) {
                    failureLogged = true
                    Log.i(TAG, "desktop copy unavailable (code=$result); retrying quietly")
                }
            }
            withTimeoutOrNull(REFRESH_MS) { layoutWake.receive() }
        }
        } finally {
            surface.removeOnLayoutChangeListener(layoutListener)
            layoutWake.close()
        }
    }
    return snapshot
}

internal fun findDesktopSurface(root: View): SurfaceView? {
    if (root is SurfaceView) return root
    if (root is ViewGroup) {
        for (i in 0 until root.childCount) {
            findDesktopSurface(root.getChildAt(i))?.let { return it }
        }
    }
    return null
}

/**
 * Draws the frosted desktop copy. Place it inside the veil, beneath the
 * veil's tint. [opacity] fades the whole glass in and out. An optional
 * [overlaySnapshot] (such as a target workspace's saved preview during a
 * switch) blends over the base glass using the identical blur radius,
 * vibrancy, counter-translation and leading-edge thaw.
 */
@Composable
fun PlasmaFrostBackdrop(
    snapshot: () -> ImageBitmap?,
    opacity: () -> Float,
    overlaySnapshot: () -> ImageBitmap? = { null },
    overlayOpacity: () -> Float = { 0f },
    overlayScale: () -> Float = { 1f },
) {
    if (Build.VERSION.SDK_INT < 31) return
    val veil = LocalPortalVeil.current
    val strong = rememberGraphicsLayer()
    val light = rememberGraphicsLayer()
    val lightMasked = rememberGraphicsLayer()
    val composed = rememberGraphicsLayer()
    val blurCache = remember { PlasmaBlurCache() }
    val overlayStrong = rememberGraphicsLayer()
    val overlayLight = rememberGraphicsLayer()
    val overlayLightMasked = rememberGraphicsLayer()
    val overlayComposed = rememberGraphicsLayer()
    val overlayCache = remember { PlasmaBlurCache() }
    val strongEffect = remember { BlurEffect(PortalFrostStyle.StrongBlur, PortalFrostStyle.StrongBlur, TileMode.Clamp) }
    val lightEffect = remember { BlurEffect(PortalFrostStyle.LightBlur, PortalFrostStyle.LightBlur, TileMode.Clamp) }
    // Gentle vibrancy: blurred colour reads as light through glass, not mud.
    val vibrancy = PortalFrostStyle.vibrancy
    val softBandPx = with(LocalDensity.current) { 56.dp.toPx() }
    Canvas(Modifier.fillMaxSize()) {
        if (size.width < 2f || size.height < 2f) return@Canvas
        val baseAlpha = opacity().coerceIn(0f, 1f)
        val overAlpha = overlayOpacity().coerceIn(0f, 1f)
        val image = snapshot()
        val overlay = if (overAlpha > 0.001f) overlaySnapshot() else null
        if ((image == null || baseAlpha <= 0.001f) && (overlay == null || overAlpha <= 0.001f)) return@Canvas

        val lift = veil.backdropLift
        val thaw = (veil.progress * 1.6f).coerceIn(0f, 0.85f)
        val band = veil.featherBand * 1.6f + softBandPx

        // Skip drawing the base pass while the overlay completely covers it.
        if (image != null && baseAlpha > 0.001f && (overlay == null || overAlpha < 0.999f)) {
            drawFrostPass(
                image = image,
                bufferSize = IntSize(image.width, image.height),
                cropToBuffer = false,
                alpha = baseAlpha,
                extraScale = 1f,
                lift = lift,
                thaw = thaw,
                band = band,
                strong = strong,
                light = light,
                lightMasked = lightMasked,
                composed = composed,
                cache = blurCache,
                strongEffect = strongEffect,
                lightEffect = lightEffect,
                vibrancy = vibrancy,
            )
        }
        if (overlay != null && overAlpha > 0.001f) {
            // Record the overlay at the same 1/6 viewport resolution as the live
            // snapshot so StrongBlur/LightBlur produce an identical blur radius
            // and crop cleanly even if the device rotated since the preview was saved.
            val targetSize = IntSize(
                (size.width / PortalFrostStyle.SnapshotDivisor).roundToInt().coerceAtLeast(8),
                (size.height / PortalFrostStyle.SnapshotDivisor).roundToInt().coerceAtLeast(8),
            )
            drawFrostPass(
                image = overlay,
                bufferSize = targetSize,
                cropToBuffer = true,
                alpha = overAlpha,
                extraScale = overlayScale().coerceAtLeast(1f),
                lift = lift,
                thaw = thaw,
                band = band,
                strong = overlayStrong,
                light = overlayLight,
                lightMasked = overlayLightMasked,
                composed = overlayComposed,
                cache = overlayCache,
                strongEffect = strongEffect,
                lightEffect = lightEffect,
                vibrancy = vibrancy,
            )
        }
    }
}

private fun DrawScope.drawFrostPass(
    image: ImageBitmap,
    bufferSize: IntSize,
    cropToBuffer: Boolean,
    alpha: Float,
    extraScale: Float,
    lift: Float,
    thaw: Float,
    band: Float,
    strong: GraphicsLayer,
    light: GraphicsLayer,
    lightMasked: GraphicsLayer,
    composed: GraphicsLayer,
    cache: PlasmaBlurCache,
    strongEffect: BlurEffect,
    lightEffect: BlurEffect,
    vibrancy: androidx.compose.ui.graphics.ColorFilter,
) {
    val sx = size.width / bufferSize.width
    val sy = size.height / bufferSize.height

    // Only re-record and re-blur when the source image or buffer size changes,
    // never on every 120 Hz crossfade or veil lift frame.
    if (cache.recordedImage !== image || cache.recordedSize != bufferSize) {
        val drawSource: DrawScope.() -> Unit = if (cropToBuffer) {
            val fit = maxOf(
                bufferSize.width.toFloat() / image.width,
                bufferSize.height.toFloat() / image.height,
            )
            val dx = (bufferSize.width - image.width * fit) * 0.5f
            val dy = (bufferSize.height - image.height * fit) * 0.5f
            {
                translate(dx, dy) {
                    scale(fit, fit, Offset.Zero) {
                        drawImage(image, colorFilter = vibrancy)
                    }
                }
            }
        } else {
            { drawImage(image, colorFilter = vibrancy) }
        }
        strong.renderEffect = strongEffect
        strong.record(size = bufferSize, block = drawSource)
        light.renderEffect = lightEffect
        light.record(size = bufferSize, block = drawSource)
        cache.recordedImage = image
        cache.recordedSize = bufferSize
    }

    // Light frost fills the band above the leading edge and, as the veil
    // lifts, thaws the whole pane. Mask in snapshot space (cheap), after
    // the blur so the mask edge itself stays crisp in its falloff.
    val edge = (size.height - lift) / sy
    val bandTop = edge - band / sy
    val maskDirty = cache.maskedImage !== image ||
        cache.maskedSize != bufferSize ||
        abs(thaw - cache.maskedThaw) > 0.005f ||
        abs(edge - cache.maskedEdge) > 0.5f ||
        abs(bandTop - cache.maskedBandTop) > 0.5f
    if (maskDirty) {
        lightMasked.compositingStrategy = CompositingStrategy.Offscreen
        lightMasked.record(size = bufferSize) {
            drawLayer(light)
            drawRect(
                brush = Brush.verticalGradient(
                    0f to Color.Black.copy(alpha = thaw),
                    1f to Color.Black,
                    startY = bandTop,
                    endY = edge,
                ),
                blendMode = BlendMode.DstIn,
            )
        }
        // Flatten strong + lightMasked at 1/6 res so crossfading with alpha < 1
        // applies uniformly across the whole pane without double-blending the
        // leading thaw band.
        composed.record(size = bufferSize) {
            drawLayer(strong)
            drawLayer(lightMasked)
        }
        cache.maskedImage = image
        cache.maskedSize = bufferSize
        cache.maskedThaw = thaw
        cache.maskedEdge = edge
        cache.maskedBandTop = bandTop
    }
    composed.alpha = alpha
    // Counter-translate so the copy stays registered to the real desktop.
    translate(top = lift) {
        val drawLayers: DrawScope.() -> Unit = {
            scale(sx, sy, Offset.Zero) {
                drawLayer(composed)
            }
        }
        if (extraScale > 1.0005f) {
            scale(extraScale, extraScale, Offset(size.width * 0.5f, size.height * 0.5f), drawLayers)
        } else {
            drawLayers()
        }
    }
}
