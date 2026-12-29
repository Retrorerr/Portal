package app.polarbear

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.widget.FrameLayout
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.setup.BeginInstallButton
import app.polarbear.setup.LocalPortalPalette
import app.polarbear.setup.PortalAmbientBackground
import app.polarbear.setup.PortalColors
import app.polarbear.setup.PortalDimens
import app.polarbear.setup.PortalMark
import app.polarbear.setup.PortalTheme
import app.polarbear.setup.SetupLinkButton
import app.polarbear.setup.components.PortalEmphasizedAccelerate
import app.polarbear.setup.components.PortalEmphasizedDecelerate
import app.polarbear.setup.components.PortalUiDensity

/**
 * A Linux app on its way: its icon where Portal's own screens have the mark,
 * and what Portal has to say when it can't open the app yet, or at all.
 */
@SuppressLint("ViewConstructor")
internal class AppSplash(context: Context, private val app: LinuxApps.App, private val leave: () -> Unit) : FrameLayout(context) {
    private class Notice(val title: String, val text: String, val button: String?, val agreed: () -> Unit)

    private var icon by mutableStateOf<ImageBitmap?>(null)
    private var iconless by mutableStateOf(false)
    private var notice by mutableStateOf<Notice?>(null)

    // Behind the app the background must not keep moving.
    private var seen by mutableStateOf(false)

    init {
        setBackgroundColor(PortalColors.windowBackgroundArgb(context))
        addView(ComposeView(context).apply {
            setContent { PortalTheme { PortalUiDensity { if (seen) Screen() } } }
        }, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
    }

    override fun onVisibilityAggregated(isVisible: Boolean) {
        super.onVisibilityAggregated(isVisible)
        seen = isVisible
    }

    /** Whether the user is told or asked something. */
    val tells: Boolean get() = notice != null

    fun setIcon(bitmap: Bitmap?) {
        icon = bitmap?.asImageBitmap()
        iconless = bitmap == null
    }

    /** The app can't open. */
    fun say(text: String) {
        notice = Notice("Couldn't open ${app.name}", text, null) {}
    }

    /** A question before the app can open. */
    fun ask(title: String, text: String, button: String, agreed: () -> Unit) {
        if (notice?.button != null) return
        notice = Notice(title, text, button) {
            withdraw()
            agreed()
        }
    }

    /** The question is answered, here or by another card. */
    fun withdraw() {
        if (notice?.button != null) notice = null
    }

    /** The app is on its way, or there. */
    fun clear() {
        notice = null
    }

    @Composable
    private fun Screen() = BoxWithConstraints(Modifier.fillMaxSize()) {
        val palette = LocalPortalPalette.current
        // A phone on its side.
        val short = maxHeight < 480.dp
        val iconSize = if (short) PortalDimens.CompactLogoSize else PortalDimens.LogoSize
        PortalAmbientBackground(palette = palette, cardBounds = { Rect.Zero }, readyPrelude = false)
        Column(
            modifier = Modifier
                .fillMaxSize()
                .windowInsetsPadding(WindowInsets.systemBars.union(WindowInsets.displayCutout))
                .verticalScroll(rememberScrollState())
                .padding(horizontal = PortalDimens.CompactSurfacePaddingH, vertical = if (short) 8.dp else 20.dp),
            verticalArrangement = Arrangement.Center,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Box(Modifier.size(iconSize), contentAlignment = Alignment.Center) {
                icon?.let { AppIcon(it) }
                if (iconless) PortalMark(palette, iconSize)
            }
            Spacer(Modifier.height(if (short) 12.dp else 20.dp))
            AnimatedContent(
                targetState = notice,
                transitionSpec = {
                    fadeIn(tween(320, delayMillis = 60, easing = PortalEmphasizedDecelerate))
                        .togetherWith(fadeOut(tween(160, easing = PortalEmphasizedAccelerate)))
                        .using(SizeTransform(clip = false))
                },
                contentAlignment = Alignment.TopCenter,
                label = "app splash",
            ) { shown ->
                Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
                    if (shown == null) Waiting() else Told(shown, short)
                }
            }
        }
    }

    @Composable
    private fun AppIcon(image: ImageBitmap) {
        val here = remember { Animatable(0f) }
        LaunchedEffect(Unit) { here.animateTo(1f, tween(260, easing = PortalEmphasizedDecelerate)) }
        Image(
            image, null,
            Modifier.fillMaxSize().graphicsLayer {
                alpha = here.value
                scaleX = 0.92f + 0.08f * here.value
                scaleY = scaleX
            },
            contentScale = ContentScale.Fit,
        )
    }

    /** Only for a start that takes a moment: a quick one would flash the name. */
    @Composable
    private fun Waiting() {
        val here = remember { Animatable(0f) }
        LaunchedEffect(Unit) { here.animateTo(1f, tween(320, delayMillis = 500, easing = PortalEmphasizedDecelerate)) }
        Title(app.name, Modifier.graphicsLayer { alpha = here.value })
    }

    @Composable
    private fun Told(notice: Notice, short: Boolean) {
        val palette = LocalPortalPalette.current
        Title(notice.title)
        Spacer(Modifier.height(8.dp))
        Text(
            notice.text,
            Modifier.widthIn(max = 460.dp),
            fontSize = 14.sp, lineHeight = 20.sp, fontWeight = FontWeight.Medium,
            color = palette.textMuted, textAlign = TextAlign.Center,
        )
        // The button's glow keeps its own distance.
        Spacer(Modifier.height(if (notice.button == null) 14.dp else if (short) 0.dp else 28.dp))
        if (notice.button != null) {
            BeginInstallButton(
                palette = palette, centered = false, onBeginInstall = notice.agreed, label = notice.button,
                modifier = Modifier.fillMaxWidth().widthIn(max = PortalDimens.BeginMaxWidth),
            )
            if (!short) Spacer(Modifier.height(14.dp))
        }
        SetupLinkButton(if (notice.button == null) "Close" else "Not now", palette, leave)
    }

    @Composable
    private fun Title(text: String, modifier: Modifier = Modifier) = Text(
        text, modifier,
        fontSize = PortalDimens.CompactTitleSize, lineHeight = 28.sp, fontWeight = FontWeight.SemiBold,
        color = LocalPortalPalette.current.textPrimary, textAlign = TextAlign.Center,
    )
}
