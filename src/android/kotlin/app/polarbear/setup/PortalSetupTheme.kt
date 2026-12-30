package app.polarbear.setup

// Portal CONFIGURE screen tokens.
// Official palette: charcoal #191B1C, ivory #F1EBDD, orange #F07949.
// Dark is the primary target; light stays coherent. Appearance follows the
// Android system theme unless the user picks Dark/Light for preview.

import android.content.Context
import android.content.res.Configuration
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import app.polarbear.setup.components.PortalEmphasized
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.remember
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

@Immutable
data class PortalPalette(
    val background: Color,
    val surfaceTop: Color,
    val surfaceBottom: Color,
    val surfaceBorder: Color,
    val surfaceShadow: Color,
    val textPrimary: Color,
    val textSecondary: Color,
    val textMuted: Color,
    val trackFill: Color,
    val selectionPill: Color,
    val selectionHighlight: Color,
    val pressedFill: Color,
    val selectionText: Color,
    val optionText: Color,
    val accent: Color,
    val accentSoft: Color,
    val accentText: Color,
    /** A solid orange shape: the segmented control's pill, softened by the surface behind it. Lines and icons keep [accent]. */
    val accentFill: Color,
    /** Text and marks on [accentFill]. */
    val onAccent: Color,
    val buttonInterior: Color,
    val buttonOutline: Color,
    val glow: Color,
    val scrim: Color,
    val arcIvory: Color,
    val arcOrange: Color,
    val logoMain: Color,
    val logoThreshold: Color,
    // Ambient drifting fragments: the aperture pieces take [fragmentInk],
    // thresholds stay orange. Gains lift the tuned dark-mode opacities so the
    // same pieces stay perceptible on a bright ground.
    val fragmentInk: Color,
    val fragmentGain: Float,
    val thresholdGain: Float,
    val pillShadow: Color,
    val isDark: Boolean,
)

/** Each surface keeps its own size-dependent shader across recompositions. */
@Composable
internal fun PortalPalette.rememberSurfaceBrush(): Brush = remember(surfaceTop, surfaceBottom) {
    Brush.verticalGradient(listOf(surfaceTop, surfaceBottom))
}

object PortalColors {
    val Charcoal = Color(0xFF191B1C)
    val Ivory = Color(0xFFF1EBDD)
    val Orange = Color(0xFFF07949)
    val Cream = Color(0xFFF4EEE1)

    const val CharcoalArgb: Int = 0xFF191B1C.toInt()
    const val CreamArgb: Int = 0xFFF4EEE1.toInt()

    private val DarkPalette = PortalPalette(
        background = Charcoal,
        surfaceTop = Color(0x16F1EBDD),
        surfaceBottom = Color(0x0BF1EBDD),
        surfaceBorder = Color(0x14F1EBDD),
        surfaceShadow = Color(0x55000000),
        textPrimary = Ivory,
        textSecondary = Color(0xBFF1EBDD),
        textMuted = Color(0xC4BDB7AA),
        trackFill = Color(0x08F1EBDD),
        selectionPill = Color(0xA8F07949),
        selectionHighlight = Color(0x14FFFFFF),
        pressedFill = Color(0x1EF1EBDD),
        selectionText = Ivory,
        optionText = Color(0x99CFC6B8),
        accent = Orange,
        accentSoft = Orange,
        accentText = Orange,
        accentFill = Color(0xA8F07949),
        onAccent = Ivory,
        buttonInterior = Color(0xFF191B1C),
        buttonOutline = Color(0x66F07949),
        glow = Orange,
        scrim = Color(0x73000000),
        arcIvory = Color(0x0AF1EBDD),
        arcOrange = Color(0x14F07949),
        logoMain = Ivory,
        logoThreshold = Orange,
        fragmentInk = Ivory,
        fragmentGain = 1f,
        thresholdGain = 1f,
        pillShadow = Color(0x40000000),
        isDark = true,
    )

    private val LightPalette = PortalPalette(
        background = Cream,
        surfaceTop = Color(0x99FFFFFF),
        surfaceBottom = Color(0x7FFDFBF4),
        surfaceBorder = Color(0x16191B1C),
        surfaceShadow = Color(0x14191B1C),
        textPrimary = Color(0xFF222425),
        textSecondary = Color(0xFF4C4E4E),
        // Darkened for WCAG AA readability on cream and frosted white cards.
        textMuted = Color(0xFF635E58),
        trackFill = Color(0x0A191B1C),
        // A sheet of paper lifted off the track: the orange tint read as
        // salmon on cream, and charcoal text stays crisp on white.
        selectionPill = Color(0xFFFFFDF8),
        selectionHighlight = Color(0x00FFFFFF),
        pressedFill = Color(0x14191B1C),
        selectionText = Color(0xFF222425),
        optionText = Color(0xFF67615A),
        accent = Orange,
        accentSoft = Orange,
        // Warm burnt ember for small text on cream/paper (>= 5.1:1 contrast).
        accentText = Color(0xFFB8471B),
        // Opaque: orange that lets cream through reads as salmon.
        accentFill = Color(0xFFE8855C),
        onAccent = Charcoal,
        buttonInterior = Color(0xFF1E2021),
        buttonOutline = Color(0x5CF07949),
        glow = Color(0xFFF07949),
        scrim = Color(0x4D191B1C),
        arcIvory = Color(0x0A191B1C),
        arcOrange = Color(0x16F07949),
        // The official monochrome reading of the mark: an ivory aperture
        // vanishes on cream, so it inks in charcoal with the orange threshold.
        logoMain = Color(0xFF222425),
        logoThreshold = Orange,
        fragmentInk = Charcoal,
        fragmentGain = 1.5f,
        thresholdGain = 2.4f,
        pillShadow = Color(0x24191B1C),
        isDark = false,
    )

    fun dark(): PortalPalette = DarkPalette

    fun light(): PortalPalette = LightPalette

    fun windowBackgroundArgb(context: Context): Int {
        val night = (context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) ==
            Configuration.UI_MODE_NIGHT_YES
        return if (night) CharcoalArgb else CreamArgb
    }
}

val LocalPortalPalette = compositionLocalOf { PortalColors.dark() }

@Composable
fun resolvePalette(mode: AppearanceMode, animate: Boolean = true): PortalPalette {
    val systemDark = isSystemInDarkTheme()
    val target = when (mode) {
        AppearanceMode.Dark -> PortalColors.dark()
        AppearanceMode.Light -> PortalColors.light()
        AppearanceMode.System -> if (systemDark) PortalColors.dark() else PortalColors.light()
    }
    if (!animate) return target
    return target.copy(
        background = animateColorAsState(target.background, tween(360, easing = PortalEmphasized), label = "theme background").value,
        surfaceTop = animateColorAsState(target.surfaceTop, tween(360, easing = PortalEmphasized), label = "theme surfaceTop").value,
        surfaceBottom = animateColorAsState(target.surfaceBottom, tween(360, easing = PortalEmphasized), label = "theme surfaceBottom").value,
        surfaceBorder = animateColorAsState(target.surfaceBorder, tween(360, easing = PortalEmphasized), label = "theme surfaceBorder").value,
        surfaceShadow = animateColorAsState(target.surfaceShadow, tween(360, easing = PortalEmphasized), label = "theme surfaceShadow").value,
        textPrimary = animateColorAsState(target.textPrimary, tween(360, easing = PortalEmphasized), label = "theme textPrimary").value,
        textSecondary = animateColorAsState(target.textSecondary, tween(360, easing = PortalEmphasized), label = "theme textSecondary").value,
        textMuted = animateColorAsState(target.textMuted, tween(360, easing = PortalEmphasized), label = "theme textMuted").value,
        trackFill = animateColorAsState(target.trackFill, tween(360, easing = PortalEmphasized), label = "theme trackFill").value,
        selectionPill = animateColorAsState(target.selectionPill, tween(360, easing = PortalEmphasized), label = "theme selectionPill").value,
        selectionHighlight = animateColorAsState(target.selectionHighlight, tween(360, easing = PortalEmphasized), label = "theme selectionHighlight").value,
        pressedFill = animateColorAsState(target.pressedFill, tween(360, easing = PortalEmphasized), label = "theme pressedFill").value,
        selectionText = animateColorAsState(target.selectionText, tween(360, easing = PortalEmphasized), label = "theme selectionText").value,
        optionText = animateColorAsState(target.optionText, tween(360, easing = PortalEmphasized), label = "theme optionText").value,
        accent = animateColorAsState(target.accent, tween(360, easing = PortalEmphasized), label = "theme accent").value,
        accentSoft = animateColorAsState(target.accentSoft, tween(360, easing = PortalEmphasized), label = "theme accentSoft").value,
        accentText = animateColorAsState(target.accentText, tween(360, easing = PortalEmphasized), label = "theme accentText").value,
        accentFill = animateColorAsState(target.accentFill, tween(360, easing = PortalEmphasized), label = "theme accentFill").value,
        onAccent = animateColorAsState(target.onAccent, tween(360, easing = PortalEmphasized), label = "theme onAccent").value,
        buttonInterior = animateColorAsState(target.buttonInterior, tween(360, easing = PortalEmphasized), label = "theme buttonInterior").value,
        buttonOutline = animateColorAsState(target.buttonOutline, tween(360, easing = PortalEmphasized), label = "theme buttonOutline").value,
        glow = animateColorAsState(target.glow, tween(360, easing = PortalEmphasized), label = "theme glow").value,
        scrim = animateColorAsState(target.scrim, tween(360, easing = PortalEmphasized), label = "theme scrim").value,
        arcIvory = animateColorAsState(target.arcIvory, tween(360, easing = PortalEmphasized), label = "theme arcIvory").value,
        arcOrange = animateColorAsState(target.arcOrange, tween(360, easing = PortalEmphasized), label = "theme arcOrange").value,
        logoMain = animateColorAsState(target.logoMain, tween(360, easing = PortalEmphasized), label = "theme logoMain").value,
        logoThreshold = animateColorAsState(target.logoThreshold, tween(360, easing = PortalEmphasized), label = "theme logoThreshold").value,
        fragmentInk = animateColorAsState(target.fragmentInk, tween(360, easing = PortalEmphasized), label = "theme fragmentInk").value,
        pillShadow = animateColorAsState(target.pillShadow, tween(360, easing = PortalEmphasized), label = "theme pillShadow").value,
        fragmentGain = animateFloatAsState(target.fragmentGain, tween(360, easing = PortalEmphasized), label = "theme fragment gain").value,
        thresholdGain = animateFloatAsState(target.thresholdGain, tween(360, easing = PortalEmphasized), label = "theme threshold gain").value,
    )
}

/**
 * The one Compose root theme. Every Portal composition (setup/return overlay,
 * recovery, utility glass, game panels and previews) enters through this, so
 * a Material3 control can never fall back to the framework's purple scheme on
 * one screen while the rest of Portal is charcoal and orange. Text keeps its
 * pre-theme line-height behaviour: screens size their own type explicitly.
 */
@Composable
internal fun PortalTheme(
    mode: AppearanceMode = AppearanceMode.System,
    animate: Boolean = true,
    content: @Composable () -> Unit,
) {
    val palette = resolvePalette(mode, animate = animate)
    val colors = remember(palette.isDark, palette.accent, palette.accentText, palette.background, palette.textPrimary, palette.textMuted, palette.surfaceBorder) {
        if (palette.isDark) {
            darkColorScheme(
                primary = palette.accent,
                onPrimary = palette.background,
                secondary = palette.accent,
                onSecondary = palette.background,
                background = palette.background,
                onBackground = palette.textPrimary,
                surface = palette.background,
                onSurface = palette.textPrimary,
                surfaceVariant = palette.background,
                onSurfaceVariant = palette.textMuted,
                outline = palette.surfaceBorder,
                error = Color(0xFFFF6B5E),
                onError = palette.background,
                scrim = Color.Black,
            )
        } else {
            lightColorScheme(
                primary = palette.accentText,
                onPrimary = Color.White,
                secondary = palette.accentText,
                onSecondary = palette.background,
                background = palette.background,
                onBackground = palette.textPrimary,
                surface = palette.background,
                onSurface = palette.textPrimary,
                surfaceVariant = palette.background,
                onSurfaceVariant = palette.textMuted,
                outline = palette.surfaceBorder,
                error = Color(0xFFB3261E),
                onError = Color.White,
                scrim = palette.background,
            )
        }
    }
    MaterialTheme(colorScheme = colors) {
        CompositionLocalProvider(
            LocalPortalPalette provides palette,
            LocalContentColor provides palette.textPrimary,
            LocalTextStyle provides TextStyle.Default,
            content = content,
        )
    }
}

object PortalDimens {
    val SurfaceCorner: Dp = 32.dp
    val LogoSize: Dp = 84.dp
    val TitleSize = 30.sp
    val PickerMaxWidth: Dp = 560.dp
    val BeginMaxWidth: Dp = 310.dp
    val BeginHeight: Dp = 52.dp

    // Phones in portrait: below this width the card fills the screen with a
    // small gutter and a tighter inset, and the header shrinks so the title
    // keeps to one line.
    val CompactBreakpoint: Dp = 480.dp
    val CompactSurfacePaddingH: Dp = 20.dp
    val CompactLogoSize: Dp = 56.dp
    val CompactTitleSize = 22.sp
}
