package app.polarbear.setup.components

// Arch Linux ARM desktop shell selector with live animated vector previews
// and direct links to each shell's upstream repository. Every preview is drawn
// procedurally in Compose Canvas so it stays crisp at any display density and
// smoothly follows Portal's chosen dark/light appearance.

import android.animation.ValueAnimator
import android.content.Context
import android.content.Intent
import android.graphics.Matrix
import android.graphics.SurfaceTexture
import android.media.MediaPlayer
import android.net.Uri
import android.util.Log
import android.view.Surface
import android.view.TextureView
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.viewinterop.AndroidView
import java.io.File
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.setup.APERTURE_PATH
import app.polarbear.setup.ArchCompositor
import app.polarbear.setup.ArchDesktopShell
import app.polarbear.setup.PortalPalette
import app.polarbear.setup.THRESHOLD_PATH
import kotlin.math.PI
import java.util.concurrent.Executors
import kotlin.math.cos
import kotlin.math.roundToInt
import kotlin.math.sin

private const val TAG = "PortalShellSelector"
// MediaPlayer stop/release block on the media server for tens of milliseconds:
// run them here, in order, never on the main thread mid-animation.
private val ShowcasePlayerThread = Executors.newSingleThreadExecutor { task ->
    Thread(task, "shell-showcase-player").apply { isDaemon = true }
}
// Matches the recorded 1696x1200 showcase clips cleanly with zero letterboxing.
private val SHELL_PREVIEW_ASPECT = 1696f / 1200f
private val PreviewShape = RoundedCornerShape(14.dp)

private fun ArchDesktopShell.showcaseAssetPath(): String? = when (this) {
    ArchDesktopShell.Plasma -> "shell-showcase/plasma.mp4"
    ArchDesktopShell.Caelestia -> "shell-showcase/caelestia.mp4"
    ArchDesktopShell.Noctalia -> "shell-showcase/noctalia.mp4"
    ArchDesktopShell.NextKde -> "shell-showcase/nextkde.mp4"
    ArchDesktopShell.Vanilla -> "shell-showcase/vanilla.mp4"
    ArchDesktopShell.Console,
    ArchDesktopShell.CaelestiaHypr,
    ArchDesktopShell.Dms,
    ArchDesktopShell.IllogicalImpulse,
    ArchDesktopShell.Ambxst,
    ArchDesktopShell.NoctaliaHypr -> null
}

/**
 * Complete Arch Linux ARM desktop shell chooser: a compositor family switcher
 * (KDE/KWin vs direct-Anland Hyprland), a segmented shell selector, a live
 * animated preview of how the selected shell looks once set up, a short
 * summary, and a direct link to the shell's upstream repository.
 */
@Composable
internal fun ArchShellSelector(
    selected: ArchDesktopShell,
    onSelect: (ArchDesktopShell) -> Unit,
    previewDark: Boolean,
    interfaceScale: Float,
    icons: Map<String, ImageBitmap>,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
    inlinePreview: Boolean = true,
    previewPlaying: () -> Boolean = { true },
) {
    val context = LocalContext.current
    val activeCompositor = selected.compositor
    val shellsForCompositor = remember(activeCompositor) {
        ArchDesktopShell.forCompositor(activeCompositor)
    }
    // Remember each desktop while comparing compositors, including across rotation.
    var kwin by rememberSaveable { mutableStateOf(ArchDesktopShell.Plasma) }
    var hyprland by rememberSaveable { mutableStateOf(ArchDesktopShell.Vanilla) }
    Column(modifier.fillMaxWidth()) {
        SlidingSegmentedControl(
            options = ArchCompositor.entries,
            selected = activeCompositor,
            onSelect = { next ->
                if (next != activeCompositor) {
                    if (activeCompositor == ArchCompositor.KWin) kwin = selected
                    if (activeCompositor == ArchCompositor.Hyprland) hyprland = selected
                    onSelect(when (next) {
                        ArchCompositor.KWin -> kwin
                        ArchCompositor.Hyprland -> hyprland
                        ArchCompositor.Console -> ArchDesktopShell.Console
                    })
                }
            },
            label = { it.label },
            palette = palette,
            height = 48.dp,
        )
        Text(
            text = when (activeCompositor) {
                ArchCompositor.Console -> "Minimal Arch Linux ARM without a desktop or compositor."
                ArchCompositor.KWin -> "Move and resize windows freely."
                ArchCompositor.Hyprland -> "New windows tile automatically to share the screen."
            },
            color = palette.textMuted,
            fontSize = 12.sp,
            lineHeight = 16.sp,
            modifier = Modifier.padding(horizontal = 4.dp, vertical = 8.dp),
        )
        if (shellsForCompositor.size > 1) ShellTabs(shellsForCompositor, selected, onSelect, palette)
        Spacer(Modifier.height(10.dp))
        if (inlinePreview) {
            ArchShellPreview(selected, previewDark, interfaceScale, icons, palette, previewPlaying)
            Spacer(Modifier.height(12.dp))
        }
        AnimatedContent(
            targetState = selected,
            transitionSpec = {
                (fadeIn(tween(280, delayMillis = 60, easing = PortalEmphasizedDecelerate)) +
                    slideInVertically(tween(340, easing = PortalEmphasized)) { it / 5 })
                    .togetherWith(
                        fadeOut(tween(120, easing = PortalEmphasizedAccelerate)) +
                            slideOutVertically(tween(160, easing = PortalEmphasizedAccelerate)) { -it / 6 },
                    )
                    .using(SizeTransform(clip = false))
            },
            label = "arch shell metadata",
        ) { shell ->
            Column(Modifier.fillMaxWidth().padding(horizontal = 2.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        text = shell.displayTitle,
                        fontSize = 16.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.textPrimary,
                        modifier = Modifier.weight(1f),
                    )
                    RepoLinkPill(
                        label = if (shell.repoLabel.startsWith("github.com")) "GitHub" else "Website",
                        url = shell.repoUrl,
                        palette = palette,
                        onClick = { openExternalUrl(context, shell.repoUrl) },
                    )
                }
                Spacer(Modifier.height(4.dp))
                Text(
                    text = shell.description,
                    fontSize = 13.sp,
                    lineHeight = 18.sp,
                    color = palette.textMuted,
                )
            }
        }
    }
}

@Composable
internal fun ArchShellPreview(
    selected: ArchDesktopShell,
    previewDark: Boolean,
    interfaceScale: Float,
    icons: Map<String, ImageBitmap>,
    palette: PortalPalette,
    previewPlaying: () -> Boolean = { true },
) {
    AnimatedContent(
        targetState = selected,
        transitionSpec = {
            (fadeIn(tween(340, delayMillis = 50, easing = PortalEmphasizedDecelerate)) +
                scaleIn(tween(380, easing = PortalEmphasizedDecelerate), initialScale = 0.965f))
                .togetherWith(
                    fadeOut(tween(150, easing = PortalEmphasizedAccelerate)) +
                        scaleOut(tween(180, easing = PortalEmphasizedAccelerate), targetScale = 1.015f),
                )
                .using(SizeTransform(clip = false))
        },
        label = "arch shell preview",
    ) { shell ->
        if (shell == ArchDesktopShell.Console) {
            Column(
                modifier = Modifier.fillMaxWidth().aspectRatio(SHELL_PREVIEW_ASPECT)
                    .clip(PreviewShape).background(if (previewDark) Color(0xFF101519) else Color(0xFFF8F9FC))
                    .padding(18.dp),
            ) {
                Text(
                    "[desktop@portal ~]$ uname -m\naarch64\n[desktop@portal ~]$ ▋",
                    fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace,
                    fontSize = 12.sp,
                    color = if (previewDark) Color(0xFFBBECCF) else Color(0xFF125B4B),
                )
            }
        } else ShellShowcaseVideoPreview(
            shell = shell,
            dark = previewDark,
            interfaceScale = interfaceScale,
            icons = icons,
            palette = palette,
            playing = previewPlaying,
            modifier = Modifier.fillMaxWidth(),
        )
    }
}

/** Wrap on phones and at larger text sizes instead of shrinking the labels. */
@Composable
private fun ShellTabs(
    shells: List<ArchDesktopShell>,
    selected: ArchDesktopShell,
    onSelect: (ArchDesktopShell) -> Unit,
    palette: PortalPalette,
) {
    BoxWithConstraints(Modifier.fillMaxWidth().selectableGroup()) {
        val minWidth = 76.dp * LocalDensity.current.fontScale
        val capacity = (maxWidth / minWidth).toInt().coerceAtLeast(1)
        val columns = if (capacity >= shells.size) shells.size else minOf(capacity, (shells.size + 1) / 2)
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            shells.chunked(columns).forEach { row ->
                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    row.forEach { shell ->
                        val active = shell == selected
                        Box(
                            modifier = Modifier
                                .weight(1f)
                                .clip(PreviewShape)
                                .background(if (active) palette.selectionPill else palette.trackFill)
                                .selectable(active, role = Role.RadioButton) { onSelect(shell) }
                                .padding(vertical = 13.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = shell.label,
                                color = if (active) palette.selectionText else palette.optionText,
                                fontSize = 13.sp,
                                lineHeight = 18.sp,
                                fontWeight = if (active) FontWeight.SemiBold else FontWeight.Medium,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun RepoLinkPill(
    label: String,
    url: String,
    palette: PortalPalette,
    onClick: () -> Unit,
) {
    val tap = remember { MutableInteractionSource() }
    val pressed by tap.collectIsPressedAsState()
    val scale = animateFloatAsState(if (pressed) 0.97f else 1f, tween(100), label = "repo link press")
    val shape = remember { RoundedCornerShape(50) }
    val bg = if (palette.isDark) Color.White.copy(alpha = 0.06f) else Color.Black.copy(alpha = 0.045f)
    Row(
        modifier = Modifier
            .graphicsLayer {
                scaleX = scale.value
                scaleY = scale.value
            }
            .clip(shape)
            .background(bg)
            .border(1.dp, palette.surfaceBorder, shape)
            .clickable(
                interactionSource = tap,
                indication = null,
                role = Role.Button,
                onClickLabel = "Open $url",
                onClick = onClick,
            )
            .padding(horizontal = 10.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        // Git branch / repository mark
        Canvas(Modifier.size(12.dp)) {
            val stroke = 1.4.dp.toPx()
            val color = palette.accentText
            drawCircle(color, 1.9.dp.toPx(), Offset(size.width * 0.26f, size.height * 0.24f), style = Stroke(stroke))
            drawCircle(color, 1.9.dp.toPx(), Offset(size.width * 0.26f, size.height * 0.78f), style = Stroke(stroke))
            drawCircle(color, 1.9.dp.toPx(), Offset(size.width * 0.76f, size.height * 0.34f), style = Stroke(stroke))
            drawLine(color, Offset(size.width * 0.26f, size.height * 0.40f), Offset(size.width * 0.26f, size.height * 0.62f), stroke, StrokeCap.Round)
            val branch = Path().apply {
                moveTo(size.width * 0.76f, size.height * 0.50f)
                cubicTo(
                    size.width * 0.76f, size.height * 0.72f,
                    size.width * 0.36f, size.height * 0.62f,
                    size.width * 0.26f, size.height * 0.68f,
                )
            }
            drawPath(branch, color, style = Stroke(stroke, cap = StrokeCap.Round))
        }
        Spacer(Modifier.width(6.dp))
        Text(
            text = label,
            fontSize = 11.sp,
            fontWeight = FontWeight.Medium,
            color = palette.textPrimary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false),
        )
        Spacer(Modifier.width(5.dp))
        // External arrow (↗)
        Canvas(Modifier.size(10.dp)) {
            val stroke = 1.4.dp.toPx()
            val color = palette.textMuted
            drawLine(color, Offset(size.width * 0.22f, size.height * 0.78f), Offset(size.width * 0.80f, size.height * 0.20f), stroke, StrokeCap.Round)
            val head = Path().apply {
                moveTo(size.width * 0.38f, size.height * 0.20f)
                lineTo(size.width * 0.80f, size.height * 0.20f)
                lineTo(size.width * 0.80f, size.height * 0.62f)
            }
            drawPath(head, color, style = Stroke(stroke, cap = StrokeCap.Round, join = StrokeJoin.Round))
        }
    }
}

private fun openExternalUrl(context: Context, url: String) {
    val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url))
        .addCategory(Intent.CATEGORY_BROWSABLE)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    runCatching { context.startActivity(intent) }
        .onFailure { Log.w(TAG, "could not open shell repo URL $url", it) }
}

/**
 * Looping hardware-decoded video preview for [shell] from `assets/shell-showcase/`.
 * Uses a TextureView so Compose clipping, scroll fades, and veil dismissal compose
 * seamlessly. Falls back to the procedural [ShellLivePreview] if the asset or decoder
 * is unavailable.
 */
@Composable
private fun ShellShowcaseVideoPreview(
    shell: ArchDesktopShell,
    dark: Boolean,
    interfaceScale: Float,
    icons: Map<String, ImageBitmap>,
    palette: PortalPalette,
    playing: () -> Boolean,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val assetPath = remember(shell) { shell.showcaseAssetPath() }
    var videoReady by remember(assetPath) { mutableStateOf(false) }
    var videoFailed by remember(assetPath) { mutableStateOf(false) }

    if (videoFailed || assetPath == null) {
        ShellLivePreview(
            shell = shell,
            dark = dark,
            interfaceScale = interfaceScale,
            icons = icons,
            palette = palette,
            modifier = modifier,
        )
        return
    }

    val coverAlpha = animateFloatAsState(
        targetValue = if (videoReady) 0f else 1f,
        animationSpec = tween(240, easing = PortalEmphasizedDecelerate),
        label = "shell video cover",
    )

    val handle = remember(assetPath) { ShellVideoHandle(context.applicationContext, assetPath) }
    DisposableEffect(handle) {
        onDispose { handle.release() }
    }
    // Paused the moment its card starts to close: decoding into a surface
    // that is fading away only competes with the morph.
    LaunchedEffect(handle) {
        snapshotFlow { playing() }.collect { handle.setPlaying(it) }
    }

    Box(
        modifier = modifier
            .aspectRatio(SHELL_PREVIEW_ASPECT)
            .clip(PreviewShape)
            .background(if (palette.isDark) Color(0xFF101214) else Color(0xFFE7E2D8))
            .border(1.dp, palette.surfaceBorder, PreviewShape)
            .semantics {
                contentDescription = "Video preview of ${shell.displayTitle}"
            },
    ) {
        AndroidView(
            modifier = Modifier.matchParentSize(),
            factory = { ctx ->
                TextureView(ctx).apply {
                    isOpaque = true
                    surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                        override fun onSurfaceTextureAvailable(st: SurfaceTexture, w: Int, h: Int) {
                            handle.attach(
                                view = this@apply,
                                surfaceTexture = st,
                                viewWidth = w,
                                viewHeight = h,
                                onFirstFrame = { videoReady = true },
                                onError = { videoFailed = true },
                            )
                        }

                        override fun onSurfaceTextureSizeChanged(st: SurfaceTexture, w: Int, h: Int) {
                            handle.updateTransform(this@apply, w, h)
                        }

                        override fun onSurfaceTextureDestroyed(st: SurfaceTexture): Boolean {
                            // The view can come back (Home and back, a scroll or
                            // panel re-layout): keep the handle reusable.
                            videoReady = false
                            handle.detach()
                            return true
                        }

                        override fun onSurfaceTextureUpdated(st: SurfaceTexture) = Unit
                    }
                }
            },
        )
        // Keeps the surface smooth until MediaCodec delivers the first decoded
        // frame. Its alpha is read only while drawing, so the fade never
        // recomposes the preview.
        val coverColor = if (palette.isDark) Color(0xFF141618) else Color(0xFFEAE4D9)
        Box(
            modifier = Modifier
                .matchParentSize()
                .drawBehind {
                    val a = coverAlpha.value
                    if (a > 0.005f) drawRect(coverColor, alpha = a)
                },
        )
    }
}

private class ShellVideoHandle(
    private val appContext: Context,
    private val assetPath: String,
) {
    private var mediaPlayer: MediaPlayer? = null
    private var surface: Surface? = null
    private var videoWidth = 0
    private var videoHeight = 0
    private var released = false
    private var prepared = false
    private var wantPlaying = true

    fun setPlaying(play: Boolean) {
        if (play == wantPlaying) return
        wantPlaying = play
        val mp = mediaPlayer ?: return
        if (!prepared) return
        ShowcasePlayerThread.execute {
            runCatching { if (play) mp.start() else mp.pause() }
        }
    }

    fun attach(
        view: TextureView,
        surfaceTexture: SurfaceTexture,
        viewWidth: Int,
        viewHeight: Int,
        onFirstFrame: () -> Unit,
        onError: () -> Unit,
    ) {
        if (released) return
        releasePlayerOnly()
        val s = Surface(surfaceTexture)
        surface = s
        val mp = MediaPlayer()
        mediaPlayer = mp
        try {
            if (!setAssetDataSource(mp)) {
                release()
                onError()
                return
            }
            mp.isLooping = true
            mp.setVolume(0f, 0f)
            mp.setSurface(s)
            mp.setOnVideoSizeChangedListener { _, vw, vh ->
                videoWidth = vw
                videoHeight = vh
                updateTransform(view, view.width.takeIf { it > 0 } ?: viewWidth, view.height.takeIf { it > 0 } ?: viewHeight)
            }
            mp.setOnInfoListener { _, what, _ ->
                if (what == MediaPlayer.MEDIA_INFO_VIDEO_RENDERING_START) {
                    onFirstFrame()
                }
                false
            }
            mp.setOnPreparedListener { player ->
                if (released || player !== mediaPlayer) return@setOnPreparedListener
                prepared = true
                videoWidth = player.videoWidth
                videoHeight = player.videoHeight
                updateTransform(view, view.width.takeIf { it > 0 } ?: viewWidth, view.height.takeIf { it > 0 } ?: viewHeight)
                if (!wantPlaying) return@setOnPreparedListener
                runCatching { player.start() }
                    .onFailure {
                        Log.w(TAG, "could not start showcase video $assetPath", it)
                        onError()
                    }
            }
            mp.setOnErrorListener { _, what, extra ->
                Log.w(TAG, "showcase video error for $assetPath (what=$what extra=$extra)")
                release()
                onError()
                true
            }
            mp.prepareAsync()
        } catch (e: Exception) {
            Log.w(TAG, "could not prepare showcase video $assetPath", e)
            release()
            onError()
        }
    }

    private fun setAssetDataSource(mp: MediaPlayer): Boolean {
        val opened = runCatching {
            appContext.assets.openFd(assetPath).use { afd ->
                mp.setDataSource(afd.fileDescriptor, afd.startOffset, afd.length)
            }
        }
        if (opened.isSuccess) return true
        // Fallback when an APK build compressed the asset: extract once to cacheDir.
        return runCatching {
            val dir = File(appContext.cacheDir, "shell-showcase").apply { mkdirs() }
            val outFile = File(dir, assetPath.substringAfterLast('/'))
            if (!outFile.isFile || outFile.length() == 0L) {
                val tmp = File(dir, "${outFile.name}.tmp")
                appContext.assets.open(assetPath).use { input ->
                    tmp.outputStream().use { output -> input.copyTo(output) }
                }
                if (!tmp.renameTo(outFile)) tmp.delete()
            }
            mp.setDataSource(outFile.absolutePath)
        }.isSuccess
    }

    fun updateTransform(view: TextureView, viewWidth: Int, viewHeight: Int) {
        if (viewWidth <= 0 || viewHeight <= 0 || videoWidth <= 0 || videoHeight <= 0) return
        val viewAspect = viewWidth.toFloat() / viewHeight.toFloat()
        val videoAspect = videoWidth.toFloat() / videoHeight.toFloat()
        var scaleX = 1f
        var scaleY = 1f
        if (videoAspect > viewAspect) {
            scaleX = videoAspect / viewAspect
        } else {
            scaleY = viewAspect / videoAspect
        }
        val matrix = Matrix().apply {
            setScale(scaleX, scaleY, viewWidth / 2f, viewHeight / 2f)
        }
        view.setTransform(matrix)
    }

    private fun releasePlayerOnly() {
        val mp = mediaPlayer
        val s = surface
        mediaPlayer = null
        surface = null
        prepared = false
        if (mp == null && s == null) return
        mp?.apply {
            setOnPreparedListener(null)
            setOnInfoListener(null)
            setOnErrorListener(null)
            setOnVideoSizeChangedListener(null)
        }
        // release() stops playback itself; on the player thread it no longer
        // stalls the frame that removes the card (about 35 ms on a phone).
        ShowcasePlayerThread.execute {
            mp?.let { runCatching { it.release() } }
            s?.let { runCatching { it.release() } }
        }
    }

    /** The surface went away; [attach] starts again on the next one. */
    fun detach() {
        releasePlayerOnly()
    }

    fun release() {
        released = true
        releasePlayerOnly()
    }
}

/**
 * Animated desktop preview for [shell]. Used as a fallback when a showcase
 * video asset or hardware decoder is unavailable.
 */
@Composable
private fun ShellLivePreview(
    shell: ArchDesktopShell,
    dark: Boolean,
    interfaceScale: Float,
    icons: Map<String, ImageBitmap>,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
) {
    val animatorsEnabled = remember { ValueAnimator.areAnimatorsEnabled() }
    val arrival = remember(shell) { Animatable(if (animatorsEnabled) 0f else 1f) }
    LaunchedEffect(shell) {
        if (animatorsEnabled) {
            arrival.snapTo(0f)
            arrival.animateTo(1f, tween(620, easing = PortalEmphasizedDecelerate))
        } else {
            arrival.snapTo(1f)
        }
    }
    // Theme and ambient pulse are read only while drawing: the preview never
    // recomposes per frame, and Plasma (which uses neither) runs no pulse.
    val darkness = animateFloatAsState(
        targetValue = if (dark) 1f else 0f,
        animationSpec = tween(480, easing = PortalEmphasized),
        label = "shell preview theme",
    )
    val ambientPhase = if (animatorsEnabled && shell != ArchDesktopShell.Plasma) {
        val infinite = rememberInfiniteTransition(label = "shell preview ambient")
        infinite.animateFloat(
            initialValue = 0f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(
                animation = tween(4200, easing = FastOutSlowInEasing),
                repeatMode = RepeatMode.Reverse,
            ),
            label = "shell ambient pulse",
        )
    } else {
        null
    }

    if (shell == ArchDesktopShell.Plasma) {
        // Reuse Portal's native Plasma preview with a gentle arrival lift so
        // Plasma matches the Look stage identically.
        Box(
            modifier = modifier
                .aspectRatio(SHELL_PREVIEW_ASPECT)
                .clip(PreviewShape)
                .graphicsLayer {
                    val t = arrival.value
                    translationY = (1f - t) * 8f
                    alpha = 0.72f + 0.28f * t
                },
        ) {
            DesktopPreview(
                dark = dark,
                interfaceScale = interfaceScale,
                icons = icons,
                palette = palette,
                modifier = Modifier.matchParentSize(),
            )
        }
        return
    }

    val mark = remember { PathParser().parsePathString(APERTURE_PATH).toPath() }
    val threshold = remember { PathParser().parsePathString(THRESHOLD_PATH).toPath() }

    Canvas(
        modifier = modifier
            .aspectRatio(SHELL_PREVIEW_ASPECT)
            .clip(PreviewShape)
            .border(1.dp, palette.surfaceBorder, PreviewShape)
            .semantics {
                contentDescription = "Preview of ${shell.displayTitle} in ${if (dark) "dark" else "light"} mode"
            },
    ) {
        val t = arrival.value
        val d = darkness.value
        val pulse = ambientPhase?.value ?: 0.5f
        val u = size.width / 100f
        when (shell) {
            ArchDesktopShell.Console -> Unit
            ArchDesktopShell.CaelestiaHypr, ArchDesktopShell.Caelestia -> drawCaelestiaPreview(d, t, pulse, u, icons, mark, threshold)
            ArchDesktopShell.Noctalia -> drawNoctaliaPreview(d, t, pulse, u, icons)
            ArchDesktopShell.NextKde -> drawNextKdePreview(d, t, pulse, u, icons)
            ArchDesktopShell.Vanilla -> drawVanillaPreview(t, pulse, u)
            ArchDesktopShell.Dms -> drawDmsPreview(d, t, pulse, u, icons)
            ArchDesktopShell.IllogicalImpulse -> drawIllogicalImpulsePreview(d, t, pulse, u, icons)
            ArchDesktopShell.Ambxst -> drawAmbxstPreview(d, t, pulse, u, icons)
            ArchDesktopShell.NoctaliaHypr -> drawNoctaliaPreview(d, t, pulse, u, icons)
            ArchDesktopShell.Plasma -> Unit
        }
    }
}

private fun DrawScope.drawVanillaPreview(t: Float, pulse: Float, u: Float) {
    val cyan = Color(0xFF55D8FF)
    val mint = Color(0xFF65F4BC)
    val bar = Color(0xFF101D28)
    val gradient = Brush.linearGradient(listOf(cyan, mint))
    drawRect(Brush.linearGradient(listOf(Color(0xFF12455D), Color(0xFF0D242F))))
    drawRect(bar, size = Size(size.width, 4.5f * u))
    drawRoundRect(gradient, Offset(u, 0.6f * u), Size(7f * u, 3.3f * u), CornerRadius(u))
    repeat(3) { drawCircle(if (it == 0) mint else Color.Gray, 0.55f * u, Offset((11 + 4 * it) * u, 2.2f * u)) }
    drawPillBar(47f * u, 2.2f * u, 6f * u, 0.8f * u, Color.White)
    val split = (48f + 5f * pulse) * u
    val top = (7f + 3f * (1f - t)) * u
    val height = size.height - top - 2.5f * u
    drawRoundRect(gradient, Offset(2f * u, top), Size(split - 2f * u, height), CornerRadius(u))
    drawRoundRect(bar, Offset(2.3f * u, top + 0.3f * u), Size(split - 2.6f * u, height - 0.6f * u), CornerRadius(0.8f * u))
    repeat(9) {
        drawPillBar(5f * u, top + (4 + 2 * it) * u, (9 + it * 11 % 23) * u, 0.7f * u, if (it % 3 == 0) mint else cyan.copy(alpha = 0.42f))
    }
    repeat(2) {
        val y = top + it * (height / 2 + u)
        drawRoundRect(Color(0xFF263948), Offset(split + 2 * u, y), Size(size.width - split - 4 * u, height / 2 - u), CornerRadius(u))
        drawPillBar(split + 4 * u, y + 2 * u, 10 * u, 0.8f * u, Color.LightGray)
    }
}

private fun DrawScope.drawAppIcon(
    icons: Map<String, ImageBitmap>,
    id: String,
    center: Offset,
    side: Float,
    fallback: Color,
) {
    val image = icons[id]
    val px = side.roundToInt().coerceAtLeast(1)
    if (image == null) {
        drawRoundRect(
            fallback,
            Offset(center.x - side / 2f, center.y - side / 2f),
            Size(side, side),
            CornerRadius(side * 0.24f),
        )
        return
    }
    drawImage(
        image = image,
        dstOffset = IntOffset((center.x - side / 2f).roundToInt(), (center.y - side / 2f).roundToInt()),
        dstSize = IntSize(px, px),
        filterQuality = FilterQuality.Medium,
    )
}

private fun DrawScope.drawPillBar(x: Float, y: Float, w: Float, h: Float, color: Color) {
    drawRoundRect(color, Offset(x, y - h / 2f), Size(w, h), CornerRadius(h / 2f))
}

/**
 * Caelestia Shell: Material You lavender/rose wallpaper, signature curved
 * left vertical status rail with workspace pills, rounded blurred Material
 * window + floating quick-panel card, and floating dock.
 */
private fun DrawScope.drawCaelestiaPreview(
    d: Float,
    t: Float,
    pulse: Float,
    u: Float,
    icons: Map<String, ImageBitmap>,
    mark: Path,
    threshold: Path,
) {
    fun mix(light: Long, dark: Long) = lerp(Color(light), Color(dark), d)
    val bgTop = mix(0xFFF3E7F7, 0xFF1A1424)
    val bgBottom = mix(0xFFE5D7F2, 0xFF100C18)
    val accent = mix(0xFF7B4CA0, 0xFFD0BCFF)
    val accentSoft = mix(0xFFE9D8FD, 0xFF4F378B)
    val surface = mix(0xFFFBF8FF, 0xFF1D1927).copy(alpha = 0.90f)
    val card = mix(0xFFF1EBF8, 0xFF282235).copy(alpha = 0.92f)
    val ink = mix(0xFF1E1A26, 0xFFF3EEFA)

    // Material You wallpaper with drifting radial blooms
    drawRect(Brush.linearGradient(listOf(bgTop, bgBottom), Offset.Zero, Offset(size.width, size.height)))
    val bloomA = Offset(size.width * (0.28f + 0.04f * pulse), size.height * 0.24f)
    drawCircle(
        Brush.radialGradient(listOf(accent.copy(alpha = 0.30f - 0.06f * d), Color.Transparent), bloomA, size.width * 0.56f),
        radius = size.width * 0.56f,
        center = bloomA,
    )
    val bloomB = Offset(size.width * (0.82f - 0.03f * pulse), size.height * 0.84f)
    drawCircle(
        Brush.radialGradient(listOf(Color(0xFFE89AC7).copy(alpha = 0.26f), Color.Transparent), bloomB, size.width * 0.48f),
        radius = size.width * 0.48f,
        center = bloomB,
    )
    // Subtle background Portal watermark
    val wmH = size.height * 0.44f
    val wmScale = wmH / 514f
    withTransform({
        translate(size.width * 0.54f - 345f * wmScale / 2f, size.height * 0.48f - wmH / 2f)
        scale(wmScale, wmScale, Offset.Zero)
    }) {
        drawPath(mark, ink.copy(alpha = 0.045f), style = Stroke(54f))
        drawPath(threshold, accent.copy(alpha = 0.11f), style = Stroke(54f))
    }

    // Signature left vertical rail sliding in from the left edge
    val railW = 5.4f * u
    val railSlide = (1f - t) * (-railW * 1.4f)
    val railRect = Rect(
        Offset(1.4f * u + railSlide, 2.6f * u),
        Size(railW, size.height - 5.2f * u),
    )
    drawRoundRect(surface, railRect.topLeft, railRect.size, CornerRadius(2.4f * u))
    drawRoundRect(accent.copy(alpha = 0.22f), railRect.topLeft, railRect.size, CornerRadius(2.4f * u), style = Stroke(0.18f * u))

    // Top launcher dot on rail
    drawCircle(accent, 1.35f * u, Offset(railRect.center.x, railRect.top + 3.0f * u))
    // Vertical workspace pills (active pill gently breathes)
    val wsStartY = railRect.top + 8.0f * u
    for (i in 0..4) {
        val active = i == 0
        val pillH = if (active) (3.4f + 0.5f * pulse) * u else 1.4f * u
        val y = wsStartY + i * 2.9f * u + (if (i > 0) 2.2f * u else 0f)
        drawRoundRect(
            color = if (active) accent else ink.copy(alpha = 0.26f),
            topLeft = Offset(railRect.center.x - 0.72f * u, y),
            size = Size(1.44f * u, pillH),
            cornerRadius = CornerRadius(0.72f * u),
        )
    }
    // Bottom clock & status dots on rail
    drawPillBar(railRect.center.x - 1.2f * u, railRect.bottom - 6.6f * u, 2.4f * u, 0.7f * u, ink.copy(alpha = 0.78f))
    drawPillBar(railRect.center.x - 1.0f * u, railRect.bottom - 5.2f * u, 2.0f * u, 0.55f * u, accent.copy(alpha = 0.85f))
    drawCircle(ink.copy(alpha = 0.45f), 0.55f * u, Offset(railRect.center.x, railRect.bottom - 2.6f * u))

    // Main rounded Material You window
    val winLift = (1f - t) * 4.5f * u
    val winRect = Rect(
        Offset(10.5f * u, 6.5f * u + winLift),
        Size(51f * u, 37f * u),
    )
    drawRoundRect(Color.Black.copy(alpha = 0.16f + 0.12f * d), winRect.topLeft + Offset(0f, 0.9f * u), winRect.size, CornerRadius(2.2f * u))
    drawRoundRect(surface.copy(alpha = (0.94f * t).coerceIn(0f, 1f)), winRect.topLeft, winRect.size, CornerRadius(2.2f * u))
    drawRoundRect(accent.copy(alpha = 0.20f), winRect.topLeft, winRect.size, CornerRadius(2.2f * u), style = Stroke(0.16f * u))
    // Window sidebar + hero card
    drawRoundRect(card, winRect.topLeft + Offset(1.8f * u, 2.0f * u), Size(12.5f * u, winRect.height - 4.0f * u), CornerRadius(1.5f * u))
    drawRoundRect(accentSoft, winRect.topLeft + Offset(3.0f * u, 4.0f * u), Size(10.1f * u, 3.0f * u), CornerRadius(1.0f * u))
    for (r in 1..4) {
        drawPillBar(winRect.left + 3.4f * u, winRect.top + 5.5f * u + r * 3.8f * u, 7.6f * u, 0.65f * u, ink.copy(alpha = 0.30f))
    }
    // Right content blocks
    val contentX = winRect.left + 16.5f * u
    val contentW = winRect.width - 18.5f * u
    drawRoundRect(
        Brush.linearGradient(listOf(accent.copy(alpha = 0.55f), Color(0xFFE89AC7).copy(alpha = 0.45f))),
        Offset(contentX, winRect.top + 2.2f * u),
        Size(contentW, 13.5f * u),
        CornerRadius(1.6f * u),
    )
    drawPillBar(contentX + 2.2f * u, winRect.top + 7.2f * u, contentW * 0.48f, 1.1f * u, Color.White.copy(alpha = 0.90f))
    drawPillBar(contentX + 2.2f * u, winRect.top + 10.2f * u, contentW * 0.66f, 0.6f * u, Color.White.copy(alpha = 0.65f))
    for (c in 0..1) {
        val cx = contentX + c * (contentW * 0.52f)
        drawRoundRect(card, Offset(cx, winRect.top + 17.6f * u), Size(contentW * 0.48f, 16.8f * u), CornerRadius(1.5f * u))
        drawPillBar(cx + 1.8f * u, winRect.top + 21.4f * u, contentW * 0.28f, 0.7f * u, ink.copy(alpha = 0.48f))
        drawPillBar(cx + 1.8f * u, winRect.top + 24.4f * u, contentW * 0.34f, 0.55f * u, ink.copy(alpha = 0.26f))
    }

    // Material You Overview / Quick-settings floating card on the right
    val qsSlide = (1f - t) * 7f * u
    val qsRect = Rect(
        Offset(64.5f * u + qsSlide, 8.5f * u),
        Size(31.5f * u, 33.5f * u),
    )
    drawRoundRect(Color.Black.copy(alpha = 0.16f + 0.12f * d), qsRect.topLeft + Offset(0f, 0.8f * u), qsRect.size, CornerRadius(2.4f * u))
    drawRoundRect(surface, qsRect.topLeft, qsRect.size, CornerRadius(2.4f * u))
    drawRoundRect(accent.copy(alpha = 0.24f), qsRect.topLeft, qsRect.size, CornerRadius(2.4f * u), style = Stroke(0.16f * u))
    // 2x2 Material You tonal quick tiles
    val tileW = (qsRect.width - 5.4f * u) / 2f
    val tileH = 5.4f * u
    for (idx in 0..3) {
        val col = idx % 2
        val row = idx / 2
        val tx = qsRect.left + 2.0f * u + col * (tileW + 1.4f * u)
        val ty = qsRect.top + 2.6f * u + row * (tileH + 1.4f * u)
        val activeTile = idx == 0 || idx == 3
        drawRoundRect(if (activeTile) accent else card, Offset(tx, ty), Size(tileW, tileH), CornerRadius(1.8f * u))
        drawPillBar(tx + 1.6f * u, ty + tileH / 2f, tileW * 0.52f, 0.65f * u, if (activeTile) bgBottom else ink.copy(alpha = 0.65f))
    }
    // Volume slider + media strip
    val sliderY = qsRect.top + 18.2f * u
    drawRoundRect(card, Offset(qsRect.left + 2.0f * u, sliderY), Size(qsRect.width - 4.0f * u, 2.2f * u), CornerRadius(1.1f * u))
    drawRoundRect(accent, Offset(qsRect.left + 2.0f * u, sliderY), Size((qsRect.width - 4.0f * u) * (0.64f + 0.08f * pulse), 2.2f * u), CornerRadius(1.1f * u))
    drawRoundRect(card, Offset(qsRect.left + 2.0f * u, qsRect.top + 22.8f * u), Size(qsRect.width - 4.0f * u, 8.4f * u), CornerRadius(1.8f * u))
    drawCircle(accentSoft, 2.4f * u, Offset(qsRect.left + 6.0f * u, qsRect.top + 27.0f * u))
    drawPillBar(qsRect.left + 10.0f * u, qsRect.top + 25.8f * u, 11.5f * u, 0.7f * u, ink.copy(alpha = 0.72f))
    drawPillBar(qsRect.left + 10.0f * u, qsRect.top + 28.0f * u, 7.5f * u, 0.5f * u, ink.copy(alpha = 0.40f))

    // Bottom floating Caelestia dock rising in
    val dockW = 30f * u
    val dockH = 6.2f * u
    val dockDrop = (1f - t) * (dockH * 1.5f)
    val dockRect = Rect(
        Offset(size.width * 0.52f - dockW / 2f, size.height - dockH - 2.0f * u + dockDrop),
        Size(dockW, dockH),
    )
    drawRoundRect(surface, dockRect.topLeft, dockRect.size, CornerRadius(2.2f * u))
    drawRoundRect(accent.copy(alpha = 0.22f), dockRect.topLeft, dockRect.size, CornerRadius(2.2f * u), style = Stroke(0.16f * u))
    val dockApps = listOf("konsole", "dolphin", "firefox", "kate")
    val iconSide = 3.8f * u
    val spacing = dockW / (dockApps.size + 0.6f)
    dockApps.forEachIndexed { i, id ->
        val cx = dockRect.left + spacing * (i + 0.8f)
        drawAppIcon(icons, id, Offset(cx, dockRect.center.y), iconSide, accent)
        if (i == 0) {
            drawCircle(accent, 0.42f * u, Offset(cx, dockRect.bottom - 0.7f * u))
        }
    }
}

/**
 * Noctalia Shell: deep midnight-indigo wallpaper with sweeping gold arc &
 * crescent moon glow, floating rounded blurred top bar with numbered
 * workspaces + centered clock + status icons, frosted bottom dock with
 * running badge, and sleek Control Center card.
 */
private fun DrawScope.drawNoctaliaPreview(
    d: Float,
    t: Float,
    pulse: Float,
    u: Float,
    icons: Map<String, ImageBitmap>,
) {
    fun mix(light: Long, dark: Long) = lerp(Color(light), Color(dark), d)
    val wallTop = mix(0xFFE7ECF8, 0xFF0B1033)
    val wallMid = mix(0xFFD5DEF2, 0xFF10194A)
    val wallBottom = mix(0xFFC8D3EC, 0xFF070B22)
    val gold = mix(0xFFD49A2A, 0xFFF7E596)
    val lavender = mix(0xFF5668B8, 0xFFAAB8FF)
    val barBg = mix(0xFFF6F7FB, 0xFF131624).copy(alpha = 0.88f)
    val panelBg = mix(0xFFFAFBFD, 0xFF161929).copy(alpha = 0.92f)
    val tileBg = mix(0xFFECEFF7, 0xFF21263B)
    val ink = mix(0xFF1A1F33, 0xFFF2F4FF)

    // Midnight indigo wallpaper + sweeping gold arcs
    drawRect(Brush.verticalGradient(listOf(wallTop, wallMid, wallBottom)))
    val glowCenter = Offset(size.width * 0.40f, size.height * 0.52f)
    drawCircle(
        Brush.radialGradient(listOf(lavender.copy(alpha = 0.24f + 0.08f * pulse), Color.Transparent), glowCenter, size.width * 0.42f),
        radius = size.width * 0.42f,
        center = glowCenter,
    )
    // Golden ribbon curves (matching Noctalia's iconic wallpaper)
    val arc1 = Path().apply {
        moveTo(-4f * u, size.height * 0.56f)
        quadraticTo(size.width * 0.18f, size.height * 0.30f, size.width * 0.34f, -4f * u)
    }
    drawPath(arc1, gold.copy(alpha = 0.48f), style = Stroke(0.32f * u))
    val arc2 = Path().apply {
        moveTo(size.width * 0.64f, size.height + 4f * u)
        quadraticTo(size.width * 0.82f, size.height * 0.70f, size.width + 4f * u, size.height * 0.54f)
    }
    drawPath(arc2, gold.copy(alpha = 0.42f), style = Stroke(0.30f * u))

    // Crescent moon emblem on the left half of the wallpaper
    val moonCenter = Offset(size.width * 0.33f, size.height * 0.50f)
    val moonR = 11.2f * u
    drawCircle(gold.copy(alpha = 0.88f), moonR, moonCenter)
    drawCircle(wallMid, moonR * 0.84f, moonCenter + Offset(3.4f * u, -1.6f * u))
    // Owl silhouette cue inside crescent
    drawCircle(lavender.copy(alpha = 0.85f), 4.6f * u, moonCenter + Offset(1.8f * u, 0.8f * u))
    drawCircle(wallBottom.copy(alpha = 0.7f), 0.7f * u, moonCenter + Offset(0.5f * u, 0.2f * u))
    drawCircle(wallBottom.copy(alpha = 0.7f), 0.7f * u, moonCenter + Offset(3.1f * u, 0.2f * u))

    // Floating rounded blurred top bar dropping in
    val barH = 4.5f * u
    val barSlide = (1f - t) * (-barH * 1.6f)
    val barRect = Rect(Offset(6.5f * u, 1.4f * u + barSlide), Size(size.width - 13f * u, barH))
    drawRoundRect(barBg, barRect.topLeft, barRect.size, CornerRadius(1.5f * u))
    drawRoundRect(ink.copy(alpha = 0.12f), barRect.topLeft, barRect.size, CornerRadius(1.5f * u), style = Stroke(0.15f * u))
    // Start: launcher + wallpaper + workspace pills (1 active breathing + 2..5)
    val by = barRect.center.y
    drawCircle(ink.copy(alpha = 0.65f), 0.72f * u, Offset(barRect.left + 2.4f * u, by))
    drawRoundRect(
        gold,
        Offset(barRect.left + 4.8f * u, by - 0.9f * u),
        Size((3.0f + 0.45f * pulse) * u, 1.8f * u),
        CornerRadius(0.9f * u),
    )
    for (w in 1..4) {
        drawCircle(ink.copy(alpha = 0.28f), 0.65f * u, Offset(barRect.left + 9.6f * u + (w - 1) * 2.0f * u, by))
    }
    // Center clock
    drawPillBar(barRect.center.x - 2.6f * u, by, 5.2f * u, 0.85f * u, ink.copy(alpha = 0.85f))
    // End: status pills (volume, battery, cc, session)
    drawPillBar(barRect.right - 13.5f * u, by, 3.6f * u, 0.7f * u, ink.copy(alpha = 0.55f))
    drawPillBar(barRect.right - 8.8f * u, by, 3.4f * u, 0.7f * u, ink.copy(alpha = 0.75f))
    drawCircle(gold.copy(alpha = 0.85f), 0.7f * u, Offset(barRect.right - 3.6f * u, by))
    drawCircle(ink.copy(alpha = 0.65f), 0.6f * u, Offset(barRect.right - 1.8f * u, by))

    // Noctalia Control Center card gliding in on the right
    val ccLift = (1f - t) * (-4f * u)
    val ccRect = Rect(Offset(53.5f * u, 8.2f * u + ccLift), Size(39.5f * u, 36.5f * u))
    drawRoundRect(Color.Black.copy(alpha = 0.24f), ccRect.topLeft + Offset(0f, 1.0f * u), ccRect.size, CornerRadius(2.0f * u))
    drawRoundRect(panelBg, ccRect.topLeft, ccRect.size, CornerRadius(2.0f * u))
    drawRoundRect(gold.copy(alpha = 0.24f), ccRect.topLeft, ccRect.size, CornerRadius(2.0f * u), style = Stroke(0.16f * u))
    // Compact sidebar strip inside CC
    val sbRect = Rect(ccRect.topLeft + Offset(1.4f * u, 1.6f * u), Size(4.2f * u, ccRect.height - 3.2f * u))
    drawRoundRect(tileBg, sbRect.topLeft, sbRect.size, CornerRadius(1.2f * u))
    drawRoundRect(gold, sbRect.topLeft + Offset(0.7f * u, 1.0f * u), Size(2.8f * u, 2.8f * u), CornerRadius(0.9f * u))
    for (s in 1..5) {
        drawCircle(ink.copy(alpha = 0.38f), 0.62f * u, Offset(sbRect.center.x, sbRect.top + 3.0f * u + s * 4.4f * u))
    }
    // Banner + shortcut grid (rich indigo card in both light and dark modes)
    val mainX = sbRect.right + 1.8f * u
    val mainW = ccRect.right - mainX - 1.8f * u
    val bannerA = mix(0xFF3E4E8E, 0xFF10194A)
    val bannerB = mix(0xFF5A6CB8, 0xFF1D2966)
    drawRoundRect(
        Brush.linearGradient(listOf(bannerA, bannerB)),
        Offset(mainX, ccRect.top + 2.0f * u),
        Size(mainW, 11.2f * u),
        CornerRadius(1.4f * u),
    )
    drawPillBar(mainX + 2.0f * u, ccRect.top + 5.6f * u, mainW * 0.44f, 0.95f * u, Color.White.copy(alpha = 0.90f))
    drawPillBar(mainX + 2.0f * u, ccRect.top + 8.4f * u, mainW * 0.62f, 0.55f * u, gold.copy(alpha = 0.85f))
    // 2x3 shortcuts grid
    val scW = (mainW - 1.6f * u) / 2f
    val scH = 5.4f * u
    for (idx in 0..5) {
        val col = idx % 2
        val row = idx / 2
        val sx = mainX + col * (scW + 1.6f * u)
        val sy = ccRect.top + 14.8f * u + row * (scH + 1.4f * u)
        val isLit = idx == 0
        drawRoundRect(if (isLit) gold else tileBg, Offset(sx, sy), Size(scW, scH), CornerRadius(1.3f * u))
        drawPillBar(sx + 1.6f * u, sy + scH / 2f, scW * 0.50f, 0.62f * u, if (isLit) wallBottom else ink.copy(alpha = 0.62f))
    }

    // Floating Noctalia bottom dock rising in
    val dockW = 24f * u
    val dockH = 6.2f * u
    val dockDrop = (1f - t) * (dockH * 1.5f)
    val dockRect = Rect(
        Offset(size.width / 2f - dockW / 2f, size.height - dockH - 1.6f * u + dockDrop),
        Size(dockW, dockH),
    )
    drawRoundRect(barBg, dockRect.topLeft, dockRect.size, CornerRadius(1.8f * u))
    drawRoundRect(ink.copy(alpha = 0.14f), dockRect.topLeft, dockRect.size, CornerRadius(1.8f * u), style = Stroke(0.15f * u))
    val noctaliaApps = listOf("konsole", "dolphin", "firefox")
    val iconSide = 3.9f * u
    val step = dockW / (noctaliaApps.size + 0.5f)
    noctaliaApps.forEachIndexed { idx, id ->
        val cx = dockRect.left + step * (idx + 0.75f)
        drawAppIcon(icons, id, Offset(cx, dockRect.center.y), iconSide, lavender)
        if (idx == 0) {
            // Active instance badge dot
            drawCircle(gold, 0.78f * u, Offset(cx + 1.5f * u, dockRect.top + 1.3f * u))
        }
    }
}

/**
 * NextKde (KOS Desktop Shell): blurred purple-amber bokeh wallpaper, clean
 * transparent top bar, macOS-style window with red/yellow/green traffic-light
 * buttons, Liquid Glass Control Center refracting on the right, and a
 * pill-shaped Liquid Glass bottom dock with specular rim and weather pill.
 */
private fun DrawScope.drawNextKdePreview(
    d: Float,
    t: Float,
    pulse: Float,
    u: Float,
    icons: Map<String, ImageBitmap>,
) {
    fun mix(light: Long, dark: Long) = lerp(Color(light), Color(dark), d)
    val wallA = mix(0xFF9F7EC8, 0xFF3E2D6B)
    val wallB = mix(0xFFE7B67B, 0xFF7B4A3E)
    val wallC = mix(0xFFD5A9E6, 0xFF231942)
    val glassFill = mix(0xFFFFFFFF, 0xFF1F2230).copy(alpha = if (d > 0.5f) 0.44f else 0.52f)
    val glassRim = Color.White.copy(alpha = 0.36f + 0.14f * pulse)
    val winBg = mix(0xFFF6F7FA, 0xFF1E2026).copy(alpha = 0.94f)
    val winSide = mix(0xFFECEEF3, 0xFF252831).copy(alpha = 0.95f)
    val ink = mix(0xFF1C1E26, 0xFFF5F6FA)

    // Blurred purple-amber bokeh wallpaper (NextKde aesthetic)
    drawRect(Brush.linearGradient(listOf(wallC, wallA, wallB), Offset.Zero, Offset(size.width, size.height)))
    // Soft glowing starburst/bokeh orbs
    val orb1 = Offset(size.width * 0.46f, size.height * 0.44f)
    drawCircle(
        Brush.radialGradient(listOf(Color(0xFF9BC6FF).copy(alpha = 0.46f), Color.Transparent), orb1, size.width * 0.28f),
        radius = size.width * 0.28f,
        center = orb1,
    )
    val orb2 = Offset(size.width * 0.22f, size.height * 0.80f)
    drawCircle(
        Brush.radialGradient(listOf(Color(0xFFF7B963).copy(alpha = 0.52f), Color.Transparent), orb2, size.width * 0.38f),
        radius = size.width * 0.38f,
        center = orb2,
    )
    // Crisp radial starburst rays (signature NextKde plasma wallpaper cue)
    val starCenter = Offset(size.width * 0.62f, size.height * 0.38f)
    for (k in 0 until 12) {
        val angle = (k * PI / 6.0) + (pulse * 0.08)
        val inner = 2.0f * u
        val outer = (5.2f + (k % 2) * 1.8f) * u
        drawLine(
            Color.White.copy(alpha = 0.42f),
            Offset(starCenter.x + (cos(angle) * inner).toFloat(), starCenter.y + (sin(angle) * inner).toFloat()),
            Offset(starCenter.x + (cos(angle) * outer).toFloat(), starCenter.y + (sin(angle) * outer).toFloat()),
            0.35f * u,
            StrokeCap.Round,
        )
    }

    // Clean transparent top menu bar
    val topH = 3.8f * u
    val topAlpha = (0.35f * t).coerceIn(0f, 1f)
    drawRect(Color.Black.copy(alpha = topAlpha * (0.58f - 0.16f * d)), Offset.Zero, Size(size.width, topH))
    val ty = topH / 2f
    drawCircle(Color.White.copy(alpha = 0.90f), 0.75f * u, Offset(2.6f * u, ty))
    drawPillBar(4.8f * u, ty, 9.5f * u, 0.72f * u, Color.White.copy(alpha = 0.85f))
    drawPillBar(size.width - 19f * u, ty, 6.2f * u, 0.60f * u, Color.White.copy(alpha = 0.72f))
    drawPillBar(size.width - 10.8f * u, ty, 3.2f * u, 0.68f * u, Color.White.copy(alpha = 0.85f))
    drawCircle(Color.White.copy(alpha = 0.82f), 0.65f * u, Offset(size.width - 5.2f * u, ty))
    drawCircle(Color.White.copy(alpha = 0.82f), 0.65f * u, Offset(size.width - 2.6f * u, ty))

    // macOS-style KOS Settings window with traffic-light controls
    val winLift = (1f - t) * 5.0f * u
    val winRect = Rect(Offset(8.5f * u, 8.2f * u + winLift), Size(54f * u, 35.5f * u))
    drawRoundRect(Color.Black.copy(alpha = 0.24f), winRect.topLeft + Offset(0f, 1.2f * u), winRect.size, CornerRadius(2.4f * u))
    drawRoundRect(winBg, winRect.topLeft, winRect.size, CornerRadius(2.4f * u))
    drawRoundRect(Color.White.copy(alpha = 0.16f), winRect.topLeft, winRect.size, CornerRadius(2.4f * u), style = Stroke(0.18f * u))
    // Left sidebar inside window
    drawRoundRect(winSide, winRect.topLeft + Offset(1.0f * u, 1.0f * u), Size(15.5f * u, winRect.height - 2.0f * u), CornerRadius(1.8f * u))
    drawRoundRect(Color(0xFF0A84FF), winRect.topLeft + Offset(2.2f * u, 5.2f * u), Size(13.1f * u, 3.2f * u), CornerRadius(0.9f * u))
    for (r in 1..4) {
        drawPillBar(winRect.left + 3.2f * u, winRect.top + 6.8f * u + r * 4.4f * u, 9.2f * u, 0.65f * u, ink.copy(alpha = 0.36f))
    }
    // Traffic light window buttons (yellow / green / red matching kos_decoration)
    val btnY = winRect.top + 2.8f * u
    drawCircle(Color(0xFFFEBC2E), 0.78f * u, Offset(winRect.right - 6.6f * u, btnY))
    drawCircle(Color(0xFF28C840), 0.78f * u, Offset(winRect.right - 4.4f * u, btnY))
    drawCircle(Color(0xFFFF5F57), 0.78f * u, Offset(winRect.right - 2.2f * u, btnY))
    // Two shape cards inside Settings preview (macOS / Material)
    val cardTop = winRect.top + 7.2f * u
    val cardW = 15.8f * u
    val cardH = 11.2f * u
    drawRoundRect(winSide, Offset(winRect.left + 19.0f * u, cardTop), Size(cardW, cardH), CornerRadius(1.4f * u))
    drawRoundRect(Color(0xFF0A84FF), Offset(winRect.left + 19.0f * u, cardTop), Size(cardW, cardH), CornerRadius(1.4f * u), style = Stroke(0.28f * u))
    drawRoundRect(winSide, Offset(winRect.left + 36.4f * u, cardTop), Size(cardW, cardH), CornerRadius(1.4f * u))
    // Liquid strength slider
    drawRoundRect(winSide, Offset(winRect.left + 19.0f * u, cardTop + 15.0f * u), Size(33.2f * u, 1.8f * u), CornerRadius(0.9f * u))
    drawRoundRect(Color(0xFF0A84FF), Offset(winRect.left + 19.0f * u, cardTop + 15.0f * u), Size(27.0f * u, 1.8f * u), CornerRadius(0.9f * u))
    drawCircle(Color.White, 1.25f * u, Offset(winRect.left + 46.0f * u, cardTop + 15.9f * u))

    // Floating Liquid Glass Control Center capsules on the right
    val ccSlide = (1f - t) * 6.5f * u
    val gx = 66.0f * u + ccSlide
    val gW = 30.0f * u
    // Top row: two liquid glass capsules
    val pillW = (gW - 1.6f * u) / 2f
    for (c in 0..1) {
        val px = gx + c * (pillW + 1.6f * u)
        val rect = Rect(Offset(px, 6.4f * u), Size(pillW, 9.2f * u))
        drawLiquidGlassPill(rect, 2.6f * u, glassFill, glassRim, u, pulse)
        drawCircle(if (c == 0) Color(0xFF0A84FF) else Color.White.copy(alpha = 0.22f), 2.0f * u, Offset(rect.left + 3.4f * u, rect.center.y))
        drawPillBar(rect.left + 6.4f * u, rect.center.y - 0.8f * u, 6.2f * u, 0.65f * u, Color.White.copy(alpha = 0.88f))
        drawPillBar(rect.left + 6.4f * u, rect.center.y + 1.0f * u, 4.4f * u, 0.48f * u, Color.White.copy(alpha = 0.55f))
    }
    // Middle row: circular glass toggles
    val toggleY = 19.8f * u
    for (k in 0..3) {
        val cx = gx + 3.4f * u + k * 7.6f * u
        val lit = k == 1
        drawCircle(if (lit) Color.White.copy(alpha = 0.90f) else glassFill, 2.7f * u, Offset(cx, toggleY))
        drawCircle(glassRim, 2.7f * u, Offset(cx, toggleY), style = Stroke(0.22f * u))
    }
    // Bottom glass Sound slider capsule
    val sndRect = Rect(Offset(gx, 24.4f * u), Size(gW, 6.6f * u))
    drawLiquidGlassPill(sndRect, 2.4f * u, glassFill, glassRim, u, pulse)
    drawRoundRect(Color.White.copy(alpha = 0.22f), Offset(sndRect.left + 2.2f * u, sndRect.bottom - 2.4f * u), Size(gW - 4.4f * u, 1.1f * u), CornerRadius(0.55f * u))
    drawRoundRect(Color.White.copy(alpha = 0.90f), Offset(sndRect.left + 2.2f * u, sndRect.bottom - 2.4f * u), Size((gW - 4.4f * u) * (0.76f + 0.08f * pulse), 1.1f * u), CornerRadius(0.55f * u))
    drawPillBar(sndRect.left + 2.2f * u, sndRect.top + 2.0f * u, 8.2f * u, 0.65f * u, Color.White.copy(alpha = 0.82f))

    // Signature pill-shaped Liquid Glass bottom dock rising in
    val dockW = 54f * u
    val dockH = 7.4f * u
    val dockDrop = (1f - t) * (dockH * 1.6f)
    val dockRect = Rect(
        Offset(size.width / 2f - dockW / 2f, size.height - dockH - 1.8f * u + dockDrop),
        Size(dockW, dockH),
    )
    drawLiquidGlassPill(dockRect, dockH / 2f, glassFill, glassRim, u, pulse)
    val dockApps = listOf("systemsettings", "dolphin", "kate", "konsole")
    val iconSide = 4.2f * u
    dockApps.forEachIndexed { idx, id ->
        val cx = dockRect.left + 4.8f * u + idx * 6.8f * u
        drawAppIcon(icons, id, Offset(cx, dockRect.center.y), iconSide, Color(0xFF0A84FF))
        if (idx == 0 || idx == 3) {
            drawCircle(Color.White.copy(alpha = 0.90f), 0.38f * u, Offset(cx, dockRect.bottom - 0.8f * u))
        }
    }
    // Glass divider + live widget pill inside dock
    val divX = dockRect.left + 30.8f * u
    drawLine(Color.White.copy(alpha = 0.28f), Offset(divX, dockRect.top + 1.6f * u), Offset(divX, dockRect.bottom - 1.6f * u), 0.18f * u)
    val widgetRect = Rect(Offset(divX + 1.6f * u, dockRect.top + 1.0f * u), Size(20.0f * u, dockH - 2.0f * u))
    drawRoundRect(Color.White.copy(alpha = 0.14f), widgetRect.topLeft, widgetRect.size, CornerRadius(widgetRect.height / 2f))
    drawCircle(Color(0xFF4CC9F0), 1.55f * u, Offset(widgetRect.left + 3.0f * u, widgetRect.center.y))
    drawPillBar(widgetRect.left + 5.8f * u, widgetRect.center.y - 0.7f * u, 6.2f * u, 0.70f * u, Color.White.copy(alpha = 0.88f))
    drawPillBar(widgetRect.left + 5.8f * u, widgetRect.center.y + 0.9f * u, 8.2f * u, 0.48f * u, Color.White.copy(alpha = 0.58f))
    // Circular telemetry ring
    drawCircle(
        Brush.sweepGradient(listOf(Color(0xFF4CC9F0), Color(0xFF80ED99), Color(0xFFF72585), Color(0xFF4CC9F0)), Offset(widgetRect.right - 2.8f * u, widgetRect.center.y)),
        1.4f * u,
        Offset(widgetRect.right - 2.8f * u, widgetRect.center.y),
        style = Stroke(0.45f * u),
    )
}

private fun DrawScope.drawLiquidGlassPill(
    rect: Rect,
    radius: Float,
    fill: Color,
    rim: Color,
    u: Float,
    pulse: Float,
) {
    val cr = CornerRadius(radius)
    drawRoundRect(Color.Black.copy(alpha = 0.20f), rect.topLeft + Offset(0f, rect.height * 0.08f), rect.size, cr)
    drawRoundRect(fill, rect.topLeft, rect.size, cr)
    // Specular glass highlight gradient with gentle animated caustic drift
    val sheenX = rect.left + rect.width * (0.20f + 0.60f * pulse)
    drawRoundRect(
        Brush.linearGradient(
            listOf(Color.White.copy(alpha = 0.24f), Color.White.copy(alpha = 0.06f), Color.Transparent),
            start = Offset(sheenX - rect.width * 0.35f, rect.top),
            end = Offset(sheenX + rect.width * 0.25f, rect.bottom),
        ),
        rect.topLeft,
        rect.size,
        cr,
    )
    drawRoundRect(
        Brush.linearGradient(
            listOf(rim, rim.copy(alpha = 0.16f), rim.copy(alpha = 0.72f)),
            rect.topLeft,
            rect.bottomRight,
        ),
        rect.topLeft,
        rect.size,
        cr,
        style = Stroke(0.22f * u),
    )
}

/**
 * Dux / DankMaterialShell (DMS) on Hyprland: Material Design 3 floating top bar,
 * twin tiled Hyprland windows with Matugen accent borders, Dux Dash quick card,
 * and floating bottom dock.
 */
private fun DrawScope.drawDmsPreview(
    d: Float,
    t: Float,
    pulse: Float,
    u: Float,
    icons: Map<String, ImageBitmap>,
) {
    fun mix(light: Long, dark: Long) = lerp(Color(light), Color(dark), d)
    val bgTop = mix(0xFFE7F0EC, 0xFF0E1618)
    val bgBottom = mix(0xFFD5E6E1, 0xFF162228)
    val accent = mix(0xFF1F7A6E, 0xFF6AD4C0)
    val accentAlt = mix(0xFF4F6FA8, 0xFF8AB4F8)
    val surface = mix(0xFFFAFCFB, 0xFF1A2226).copy(alpha = 0.92f)
    val card = mix(0xFFECF3F0, 0xFF232E33).copy(alpha = 0.94f)
    val ink = mix(0xFF141D1B, 0xFFEFF6F4)

    drawRect(Brush.linearGradient(listOf(bgTop, bgBottom), Offset.Zero, Offset(size.width, size.height)))
    val bloomA = Offset(size.width * (0.24f + 0.04f * pulse), size.height * 0.28f)
    drawCircle(
        Brush.radialGradient(listOf(accent.copy(alpha = 0.34f), Color.Transparent), bloomA, size.width * 0.52f),
        radius = size.width * 0.52f,
        center = bloomA,
    )
    val bloomB = Offset(size.width * (0.80f - 0.03f * pulse), size.height * 0.78f)
    drawCircle(
        Brush.radialGradient(listOf(accentAlt.copy(alpha = 0.28f), Color.Transparent), bloomB, size.width * 0.46f),
        radius = size.width * 0.46f,
        center = bloomB,
    )

    // Floating M3 top bar
    val barSlide = (1f - t) * (-5f * u)
    val barRect = Rect(Offset(2.4f * u, 2.0f * u + barSlide), Size(size.width - 4.8f * u, 4.4f * u))
    drawRoundRect(surface, barRect.topLeft, barRect.size, CornerRadius(2.2f * u))
    drawRoundRect(accent.copy(alpha = 0.28f), barRect.topLeft, barRect.size, CornerRadius(2.2f * u), style = Stroke(0.18f * u))
    for (i in 0..3) {
        val active = i == 0
        val pw = if (active) (3.4f + 0.4f * pulse) * u else 1.4f * u
        drawRoundRect(
            if (active) accent else ink.copy(alpha = 0.28f),
            Offset(barRect.left + 2.4f * u + i * 2.6f * u + (if (i > 0) 1.8f * u else 0f), barRect.center.y - 0.65f * u),
            Size(pw, 1.3f * u),
            CornerRadius(0.65f * u),
        )
    }
    drawPillBar(size.width / 2f - 4.2f * u, barRect.center.y, 8.4f * u, 0.85f * u, ink.copy(alpha = 0.84f))
    drawCircle(accent, 0.8f * u, Offset(barRect.right - 3.0f * u, barRect.center.y))
    drawPillBar(barRect.right - 12.0f * u, barRect.center.y, 6.8f * u, 0.65f * u, ink.copy(alpha = 0.56f))

    // Hyprland tiled left window + right Dux Dash / stacked tile
    val lift = (1f - t) * 4.2f * u
    val leftTile = Rect(Offset(3.0f * u, 8.6f * u + lift), Size(54.0f * u, 48.0f * u))
    drawRoundRect(surface, leftTile.topLeft, leftTile.size, CornerRadius(2.4f * u))
    drawRoundRect(accent.copy(alpha = 0.72f), leftTile.topLeft, leftTile.size, CornerRadius(2.4f * u), style = Stroke(0.28f * u))
    drawRoundRect(card, leftTile.topLeft + Offset(2.0f * u, 2.2f * u), Size(leftTile.width - 4.0f * u, 13.0f * u), CornerRadius(1.6f * u))
    drawPillBar(leftTile.left + 4.0f * u, leftTile.top + 6.4f * u, 22f * u, 1.0f * u, accent)
    drawPillBar(leftTile.left + 4.0f * u, leftTile.top + 9.6f * u, 30f * u, 0.65f * u, ink.copy(alpha = 0.52f))
    for (row in 0..3) {
        drawPillBar(leftTile.left + 3.2f * u, leftTile.top + 19.5f * u + row * 5.8f * u, (26f + (row % 2) * 14f) * u, 0.72f * u, ink.copy(alpha = 0.34f))
    }

    val dashX = 59.6f * u + (1f - t) * 4.5f * u
    val dashTop = Rect(Offset(dashX, 8.6f * u), Size(37.4f * u, 25.0f * u))
    drawRoundRect(surface, dashTop.topLeft, dashTop.size, CornerRadius(2.4f * u))
    drawRoundRect(accent.copy(alpha = 0.24f), dashTop.topLeft, dashTop.size, CornerRadius(2.4f * u), style = Stroke(0.18f * u))
    // CPU / RAM telemetry rings inside Dux Dash
    for (k in 0..1) {
        val cx = dashTop.left + 9.4f * u + k * 18.0f * u
        val cy = dashTop.top + 10.0f * u
        drawCircle(ink.copy(alpha = 0.14f), 4.6f * u, Offset(cx, cy), style = Stroke(1.1f * u))
        drawArc(
            if (k == 0) accent else accentAlt,
            startAngle = -90f,
            sweepAngle = if (k == 0) 210f + 24f * pulse else 155f + 18f * pulse,
            useCenter = false,
            topLeft = Offset(cx - 4.6f * u, cy - 4.6f * u),
            size = Size(9.2f * u, 9.2f * u),
            style = Stroke(1.1f * u, cap = StrokeCap.Round),
        )
    }
    drawRoundRect(card, Offset(dashTop.left + 2.4f * u, dashTop.bottom - 7.4f * u), Size(dashTop.width - 4.8f * u, 5.0f * u), CornerRadius(1.4f * u))
    drawPillBar(dashTop.left + 4.4f * u, dashTop.bottom - 4.9f * u, 16f * u, 0.75f * u, ink.copy(alpha = 0.72f))

    val dashBot = Rect(Offset(dashX, 36.0f * u), Size(37.4f * u, 20.6f * u))
    drawRoundRect(surface, dashBot.topLeft, dashBot.size, CornerRadius(2.4f * u))
    drawRoundRect(accentAlt.copy(alpha = 0.24f), dashBot.topLeft, dashBot.size, CornerRadius(2.4f * u), style = Stroke(0.18f * u))
    for (c in 0..2) {
        val bx = dashBot.left + 2.4f * u + c * 11.2f * u
        drawRoundRect(
            if (c == 0) accent.copy(alpha = 0.85f) else card,
            Offset(bx, dashBot.top + 2.8f * u),
            Size(9.8f * u, 6.2f * u),
            CornerRadius(1.6f * u),
        )
    }
    drawRoundRect(ink.copy(alpha = 0.14f), Offset(dashBot.left + 2.6f * u, dashBot.bottom - 5.6f * u), Size(dashBot.width - 5.2f * u, 1.8f * u), CornerRadius(0.9f * u))
    drawRoundRect(accent, Offset(dashBot.left + 2.6f * u, dashBot.bottom - 5.6f * u), Size((dashBot.width - 5.2f * u) * (0.64f + 0.08f * pulse), 1.8f * u), CornerRadius(0.9f * u))

    // Floating bottom dock
    val dockW = 34f * u
    val dockH = 6.2f * u
    val dockRect = Rect(Offset(size.width / 2f - dockW / 2f, size.height - dockH - 1.8f * u + (1f - t) * 8f * u), Size(dockW, dockH))
    drawRoundRect(surface, dockRect.topLeft, dockRect.size, CornerRadius(dockH / 2f))
    drawRoundRect(accent.copy(alpha = 0.26f), dockRect.topLeft, dockRect.size, CornerRadius(dockH / 2f), style = Stroke(0.16f * u))
    listOf("konsole", "dolphin", "firefox").forEachIndexed { idx, id ->
        drawAppIcon(icons, id, Offset(dockRect.left + 7.2f * u + idx * 9.8f * u, dockRect.center.y), 3.8f * u, accent)
    }
}

/**
 * End-4 Illogical Impulse (ii) on Hyprland: iconic translucent Material 3 pill
 * top bar, glowing workspace overview grid, sliding right quick-settings
 * sidebar, and smooth Hyprland tiled surfaces.
 */
private fun DrawScope.drawIllogicalImpulsePreview(
    d: Float,
    t: Float,
    pulse: Float,
    u: Float,
    icons: Map<String, ImageBitmap>,
) {
    fun mix(light: Long, dark: Long) = lerp(Color(light), Color(dark), d)
    val bgTop = mix(0xFFEBE4F7, 0xFF13111E)
    val bgBottom = mix(0xFFDAE6F8, 0xFF1C172B)
    val accent = mix(0xFF6750A4, 0xFFCBB2FF)
    val accentPink = mix(0xFFB33B72, 0xFFF5A9D0)
    val surface = mix(0xFFFAF8FF, 0xFF1E1B2A).copy(alpha = 0.90f)
    val card = mix(0xFFEFEAF8, 0xFF2A253A).copy(alpha = 0.92f)
    val ink = mix(0xFF1C1826, 0xFFF5F1FF)

    drawRect(Brush.linearGradient(listOf(bgTop, bgBottom), Offset.Zero, Offset(size.width, size.height)))
    val bloomA = Offset(size.width * (0.30f + 0.04f * pulse), size.height * 0.25f)
    drawCircle(
        Brush.radialGradient(listOf(accent.copy(alpha = 0.36f), Color.Transparent), bloomA, size.width * 0.56f),
        radius = size.width * 0.56f,
        center = bloomA,
    )
    val bloomB = Offset(size.width * 0.76f, size.height * (0.76f - 0.04f * pulse))
    drawCircle(
        Brush.radialGradient(listOf(accentPink.copy(alpha = 0.28f), Color.Transparent), bloomB, size.width * 0.48f),
        radius = size.width * 0.48f,
        center = bloomB,
    )

    // Signature Illogical Impulse top pill bar with curved side clusters
    val barY = 1.6f * u + (1f - t) * (-5f * u)
    val centerPill = Rect(Offset(size.width / 2f - 17f * u, barY), Size(34f * u, 4.2f * u))
    drawRoundRect(surface, centerPill.topLeft, centerPill.size, CornerRadius(2.1f * u))
    drawRoundRect(accent.copy(alpha = 0.30f), centerPill.topLeft, centerPill.size, CornerRadius(2.1f * u), style = Stroke(0.18f * u))
    for (i in 0..4) {
        val active = i == 1
        drawCircle(
            if (active) accent else ink.copy(alpha = 0.28f),
            if (active) (1.1f + 0.15f * pulse) * u else 0.72f * u,
            Offset(centerPill.left + 5.5f * u + i * 5.75f * u, centerPill.center.y),
        )
    }
    val leftPill = Rect(Offset(2.0f * u, barY), Size(20f * u, 4.2f * u))
    drawRoundRect(surface, leftPill.topLeft, leftPill.size, CornerRadius(2.1f * u))
    drawPillBar(leftPill.left + 2.8f * u, leftPill.center.y, 12.0f * u, 0.72f * u, ink.copy(alpha = 0.72f))
    val rightPill = Rect(Offset(size.width - 22.0f * u, barY), Size(20f * u, 4.2f * u))
    drawRoundRect(surface, rightPill.topLeft, rightPill.size, CornerRadius(2.1f * u))
    drawPillBar(rightPill.left + 3.0f * u, rightPill.center.y, 9.0f * u, 0.78f * u, ink.copy(alpha = 0.80f))
    drawCircle(accentPink, 0.78f * u, Offset(rightPill.right - 3.4f * u, rightPill.center.y))

    // Central Workspace Overview modal
    val ovLift = (1f - t) * 4.0f * u
    val ovRect = Rect(Offset(4.0f * u, 9.2f * u + ovLift), Size(61.0f * u, 47.0f * u))
    drawRoundRect(surface, ovRect.topLeft, ovRect.size, CornerRadius(2.8f * u))
    drawRoundRect(accent.copy(alpha = 0.32f), ovRect.topLeft, ovRect.size, CornerRadius(2.8f * u), style = Stroke(0.20f * u))
    // Search bar inside overview
    drawRoundRect(card, Offset(ovRect.left + 8.0f * u, ovRect.top + 2.8f * u), Size(ovRect.width - 16.0f * u, 4.2f * u), CornerRadius(2.1f * u))
    drawPillBar(ovRect.left + 11.4f * u, ovRect.top + 4.9f * u, 16.0f * u, 0.72f * u, ink.copy(alpha = 0.45f))
    // 2x2 workspace thumbnails
    val cellW = 26.0f * u
    val cellH = 16.5f * u
    for (r in 0..1) {
        for (c in 0..1) {
            val cx = ovRect.left + 3.2f * u + c * (cellW + 2.6f * u)
            val cy = ovRect.top + 9.4f * u + r * (cellH + 2.6f * u)
            val active = r == 0 && c == 1
            drawRoundRect(card, Offset(cx, cy), Size(cellW, cellH), CornerRadius(1.6f * u))
            if (active) {
                drawRoundRect(accent, Offset(cx, cy), Size(cellW, cellH), CornerRadius(1.6f * u), style = Stroke(0.32f * u))
            }
            drawRoundRect(
                if (active) accent.copy(alpha = 0.30f) else ink.copy(alpha = 0.12f),
                Offset(cx + 1.8f * u, cy + 2.0f * u),
                Size(cellW * 0.48f, cellH - 4.0f * u),
                CornerRadius(1.0f * u),
            )
            drawRoundRect(
                if (active) accentPink.copy(alpha = 0.28f) else ink.copy(alpha = 0.08f),
                Offset(cx + cellW * 0.56f, cy + 2.0f * u),
                Size(cellW * 0.36f, cellH - 4.0f * u),
                CornerRadius(1.0f * u),
            )
        }
    }

    // Sliding right control/notification sidebar
    val sbX = 68.0f * u + (1f - t) * 7.0f * u
    val sbRect = Rect(Offset(sbX, 8.2f * u), Size(29.6f * u, size.height - 10.6f * u))
    drawRoundRect(surface, sbRect.topLeft, sbRect.size, CornerRadius(2.6f * u))
    drawRoundRect(accent.copy(alpha = 0.26f), sbRect.topLeft, sbRect.size, CornerRadius(2.6f * u), style = Stroke(0.18f * u))
    for (r in 0..1) {
        for (c in 0..1) {
            val tx = sbRect.left + 2.2f * u + c * 13.0f * u
            val ty = sbRect.top + 2.6f * u + r * 7.4f * u
            drawRoundRect(
                if (r == 0 && c == 0) accent else card,
                Offset(tx, ty),
                Size(12.0f * u, 6.0f * u),
                CornerRadius(1.8f * u),
            )
        }
    }
    // Audio visualizer bars inside sidebar
    for (b in 0..8) {
        val h = (2.4f + (1.8f * sin(b * 0.9f + pulse * 4f).toFloat() + 1.8f)) * u
        drawRoundRect(
            accentPink.copy(alpha = 0.78f),
            Offset(sbRect.left + 3.0f * u + b * 2.7f * u, sbRect.top + 25.5f * u - h),
            Size(1.5f * u, h),
            CornerRadius(0.75f * u),
        )
    }
    for (n in 0..2) {
        val ny = sbRect.top + 28.5f * u + n * 8.4f * u
        drawRoundRect(card, Offset(sbRect.left + 2.2f * u, ny), Size(sbRect.width - 4.4f * u, 7.0f * u), CornerRadius(1.6f * u))
        drawPillBar(sbRect.left + 4.2f * u, ny + 2.6f * u, 13.0f * u, 0.70f * u, ink.copy(alpha = 0.72f))
        drawPillBar(sbRect.left + 4.2f * u, ny + 4.8f * u, 17.5f * u, 0.50f * u, ink.copy(alpha = 0.36f))
    }

    // Bottom icon dock
    val dockW = 30f * u
    val dockH = 5.6f * u
    val dockRect = Rect(Offset(20f * u, size.height - dockH - 1.6f * u + (1f - t) * 7f * u), Size(dockW, dockH))
    drawRoundRect(surface, dockRect.topLeft, dockRect.size, CornerRadius(dockH / 2f))
    listOf("konsole", "dolphin", "firefox").forEachIndexed { idx, id ->
        drawAppIcon(icons, id, Offset(dockRect.left + 6.4f * u + idx * 8.6f * u, dockRect.center.y), 3.4f * u, accent)
    }
}

/**
 * Ambxst on Hyprland: signature sculpted top-center Dynamic Island / Notch
 * with live visualizer, crisp high-contrast tiled windows, and modular bottom
 * launcher bar.
 */
private fun DrawScope.drawAmbxstPreview(
    d: Float,
    t: Float,
    pulse: Float,
    u: Float,
    icons: Map<String, ImageBitmap>,
) {
    fun mix(light: Long, dark: Long) = lerp(Color(light), Color(dark), d)
    val bgTop = mix(0xFFEBEFF5, 0xFF0B0C10)
    val bgBottom = mix(0xFFDCE3EE, 0xFF14161F)
    val accent = mix(0xFFD94626, 0xFFFF6B4A)
    val accentSoft = mix(0xFF2563EB, 0xFF56CCF2)
    val notch = Color(0xFF0E1016)
    val surface = mix(0xFFFFFFFF, 0xFF161922).copy(alpha = 0.94f)
    val card = mix(0xFFF1F4F9, 0xFF1F2330).copy(alpha = 0.95f)
    val ink = mix(0xFF14171F, 0xFFF4F6FA)

    drawRect(Brush.linearGradient(listOf(bgTop, bgBottom), Offset.Zero, Offset(size.width, size.height)))
    val glow = Offset(size.width * 0.50f, size.height * 0.14f)
    drawCircle(
        Brush.radialGradient(listOf(accent.copy(alpha = 0.30f + 0.08f * pulse), Color.Transparent), glow, size.width * 0.44f),
        radius = size.width * 0.44f,
        center = glow,
    )
    val glow2 = Offset(size.width * 0.82f, size.height * 0.84f)
    drawCircle(
        Brush.radialGradient(listOf(accentSoft.copy(alpha = 0.24f), Color.Transparent), glow2, size.width * 0.42f),
        radius = size.width * 0.42f,
        center = glow2,
    )

    // Signature sculpted top-center Ambxst Notch / Dynamic Island
    val notchW = (38f + 3.0f * pulse) * u
    val notchH = 8.4f * u
    val notchY = (1f - t) * (-notchH)
    val notchRect = Rect(Offset(size.width / 2f - notchW / 2f, notchY), Size(notchW, notchH))
    drawRoundRect(notch, Offset(notchRect.left, notchRect.top - 2.6f * u), Size(notchRect.width, notchRect.height + 2.6f * u), CornerRadius(3.2f * u))
    drawRoundRect(accent.copy(alpha = 0.45f), Offset(notchRect.left, notchRect.top - 2.6f * u), Size(notchRect.width, notchRect.height + 2.6f * u), CornerRadius(3.2f * u), style = Stroke(0.20f * u))
    // Album art + visualizer bars inside the Dynamic Island
    drawRoundRect(
        Brush.linearGradient(listOf(accent, accentSoft)),
        Offset(notchRect.left + 2.4f * u, notchRect.top + 1.8f * u),
        Size(4.6f * u, 4.6f * u),
        CornerRadius(1.2f * u),
    )
    drawPillBar(notchRect.left + 8.6f * u, notchRect.top + 3.2f * u, 11.0f * u, 0.75f * u, Color.White.copy(alpha = 0.90f))
    drawPillBar(notchRect.left + 8.6f * u, notchRect.top + 5.2f * u, 7.6f * u, 0.52f * u, Color.White.copy(alpha = 0.55f))
    for (b in 0..4) {
        val bh = (1.6f + 1.8f * (0.5f + 0.5f * sin(b * 1.1f + pulse * 5f).toFloat())) * u
        drawRoundRect(
            accent,
            Offset(notchRect.right - 11.4f * u + b * 1.9f * u, notchRect.center.y - bh / 2f),
            Size(1.0f * u, bh),
            CornerRadius(0.5f * u),
        )
    }

    // Two sharp high-contrast Hyprland tiled windows
    val lift = (1f - t) * 4.5f * u
    val winA = Rect(Offset(3.2f * u, 12.2f * u + lift), Size(58.0f * u, 47.0f * u))
    drawRoundRect(surface, winA.topLeft, winA.size, CornerRadius(2.4f * u))
    drawRoundRect(accent.copy(alpha = 0.65f), winA.topLeft, winA.size, CornerRadius(2.4f * u), style = Stroke(0.28f * u))
    drawPillBar(winA.left + 3.2f * u, winA.top + 3.8f * u, 18f * u, 0.85f * u, accent)
    for (r in 0..5) {
        drawPillBar(
            winA.left + 3.2f * u,
            winA.top + 9.2f * u + r * 5.6f * u,
            (22f + (r * 7 % 26)) * u,
            0.70f * u,
            if (r == 2) accentSoft.copy(alpha = 0.85f) else ink.copy(alpha = 0.36f),
        )
    }

    val winB = Rect(Offset(63.8f * u, 12.2f * u + lift * 1.15f), Size(33.0f * u, 47.0f * u))
    drawRoundRect(surface, winB.topLeft, winB.size, CornerRadius(2.4f * u))
    drawRoundRect(ink.copy(alpha = 0.14f), winB.topLeft, winB.size, CornerRadius(2.4f * u), style = Stroke(0.18f * u))
    for (k in 0..2) {
        val cy = winB.top + 3.2f * u + k * 14.2f * u
        drawRoundRect(card, Offset(winB.left + 2.4f * u, cy), Size(winB.width - 4.8f * u, 11.8f * u), CornerRadius(1.8f * u))
        drawCircle(if (k == 0) accent else accentSoft, 1.5f * u, Offset(winB.left + 5.8f * u, cy + 5.9f * u))
        drawPillBar(winB.left + 9.4f * u, cy + 4.8f * u, 14f * u, 0.72f * u, ink.copy(alpha = 0.74f))
        drawPillBar(winB.left + 9.4f * u, cy + 7.2f * u, 10f * u, 0.50f * u, ink.copy(alpha = 0.38f))
    }

    // Floating bottom quick-launch capsule
    val dockW = 32f * u
    val dockH = 5.8f * u
    val dockRect = Rect(Offset(size.width / 2f - dockW / 2f, size.height - dockH - 1.6f * u + (1f - t) * 7f * u), Size(dockW, dockH))
    drawRoundRect(notch.copy(alpha = 0.90f), dockRect.topLeft, dockRect.size, CornerRadius(dockH / 2f))
    drawRoundRect(Color.White.copy(alpha = 0.16f), dockRect.topLeft, dockRect.size, CornerRadius(dockH / 2f), style = Stroke(0.16f * u))
    listOf("konsole", "dolphin", "firefox").forEachIndexed { idx, id ->
        drawAppIcon(icons, id, Offset(dockRect.left + 6.8f * u + idx * 9.2f * u, dockRect.center.y), 3.6f * u, accent)
    }
}
