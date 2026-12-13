package app.polarbear.setup

import android.animation.ValueAnimator
import android.graphics.RenderEffect
import android.graphics.RuntimeShader
import android.graphics.Shader
import android.os.Build
import android.util.Log
import android.view.ViewTreeObserver
import androidx.annotation.RequiresApi
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import app.polarbear.setup.components.PortalEmphasizedAccelerate
import app.polarbear.setup.components.PortalEmphasizedDecelerate
import app.polarbear.setup.components.setupPrepareNeeded
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.CompositionLocalProvider
import app.polarbear.setup.components.quietSemanticsHost
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.asComposeRenderEffect
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlin.math.ceil
import kotlin.math.hypot
import kotlinx.coroutines.delay

private const val TAG = "PortalLaunch"
private const val DURATION_MS = 1200
private const val SPLASH_EXIT_GRACE_MS = 2500L
private const val CAPTURE_SCALE = 0.25f
private val TravelEase = CubicBezierEasing(0.42f, 0f, 0.18f, 1f)
private val ApertureEase = CubicBezierEasing(0.58f, 0f, 0.30f, 1f)

/** One setup composition, with a temporary rendering treatment and one visible mark.
 * The host owns eligibility; this can later be gated to actual first-time setup.
 * No native surface, window, provisioning or Activity lifecycle policy is involved.
 */
@Composable
fun PortalLaunchTransition(
    playIntro: Boolean,
    splashRemoved: Boolean,
    desktopReady: Boolean,
    onContentPreDraw: () -> Unit,
    onIntroResolved: () -> Unit,
    onReadyPreludeChanged: (Boolean) -> Unit,
    onRevealCommitted: () -> Unit,
    onRevealFinished: () -> Unit,
    // Return-to-Plasma mode: use the minimal return screen as the destination
    // content while retaining the exact launch intro and every path below —
    // READY prelude, scatter, translucency, veil, swipe and handoff.
    isReturn: Boolean = false,
    sessionControls: Boolean = false,
    enterFromAbove: Boolean = sessionControls,
    dismissSignal: Int = 0,
    dismissGentle: Boolean = false,
    // Portal settings' "Hide the Portal screen": the splash's mark stays until
    // the desktop is ready, then fades onto it; the veil lifts by itself.
    straightToDesktop: Boolean = false,
) {
    val view = LocalView.current
    val context = LocalContext.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    // An installed desktop is gated too: until the Android setting it depends
    // on is on, the onboarding is the first (and only) thing shown, and the
    // veil cannot lift because the Return screen, which signals ready, has not
    // been shown yet. Decided once per launch, so ticking the setting off in
    // Settings never yanks the screen away mid-read.
    val gateNeeded = remember { isReturn && !sessionControls && setupPrepareNeeded(context) }
    var gateCleared by rememberSaveable { mutableStateOf(false) }
    // Anything the user must see first keeps the ordinary veil: the Android
    // setting gate and the first-run checklist. Repairs and updates show it
    // while they block (below).
    val quietLaunch = remember {
        straightToDesktop && !gateNeeded &&
            !app.polarbear.setup.components.setupChecklistPending(context)
    }
    var resolved by rememberSaveable { mutableStateOf(!playIntro || Build.VERSION.SDK_INT < 33) }
    var ready by remember { mutableStateOf(false) }
    var rootBounds by remember { mutableStateOf(Rect.Zero) }
    var destinationBounds by remember { mutableStateOf(Rect.Zero) }
    var setupReady by remember { mutableStateOf(sessionControls) }
    var returnRepairBlocked by remember { mutableStateOf(false) }
    val clock = remember { Animatable(0f) }
    val currentPreDraw by rememberUpdatedState(onContentPreDraw)
    val currentResolved by rememberUpdatedState(onIntroResolved)
    val currentReadyPreludeChanged by rememberUpdatedState(onReadyPreludeChanged)
    // Both modes wait for the actual measured logo destination so the
    // travelling mark cannot start before its landing slot exists.
    // If launching straight into a panel on a short landscape screen where
    // the header folds away, release the pre-draw gate once the root lays out.
    val laidOut by remember(playIntro, isReturn) {
        derivedStateOf {
            rootBounds.width > 0f && (
                destinationBounds.width > 0f ||
                    !playIntro ||
                    (isReturn && app.polarbear.ComposeOverlay.activePanel != null)
            )
        }
    }

    // Unlike a FrameLayout pre-draw, this gate cannot release before both the
    // actual CONFIGURE and its logo destination have participated in layout.
    DisposableEffect(view, laidOut) {
        val listener = object : ViewTreeObserver.OnPreDrawListener {
            override fun onPreDraw(): Boolean {
                if (laidOut) {
                    view.viewTreeObserver.removeOnPreDrawListener(this)
                    currentPreDraw()
                    ready = true
                }
                return true
            }
        }
        if (laidOut) view.viewTreeObserver.addOnPreDrawListener(listener)
        onDispose {
            if (view.viewTreeObserver.isAlive) view.viewTreeObserver.removeOnPreDrawListener(listener)
        }
    }

    DisposableEffect(lifecycle) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_PAUSE || event == Lifecycle.Event.ON_STOP) {
                // Resolve while backgrounded, even if the frame clock stops.
                resolved = true
                currentResolved()
            }
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }
    LaunchedEffect(ready, resolved, splashRemoved) {
        if (resolved) {
            currentResolved()
            Log.i(TAG, "CONFIGURE interactive; launch capture/effects released")
        } else if (ready && splashRemoved) {
            if (!ValueAnimator.areAnimatorsEnabled() ||
                !lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)) {
                resolved = true
            } else {
                Log.i(TAG, "Compose pre-draw ready and system splash removed; aperture intro started")
                // Compose's animation clock honors MotionDurationScale, including
                // a scale change to zero during playback. No wall-clock delay.
                clock.animateTo(DURATION_MS.toFloat(), tween(DURATION_MS, easing = LinearEasing))
                resolved = true
            }
        } else if (ready) {
            // CONFIGURE/destination layout is done but the platform splash layer
            // is still up: hold the intro at t=0 (centred canonical mark
            // over initial charcoal/frost) so no animation progress hides
            // behind the exiting splash and no frame lacks a mark.
            Log.i(TAG, "Compose pre-draw ready; holding intro at t=0 until system splash removed")
            // Android only calls the exit listener when it hands a splash over
            // to the app, and a launch can have none (a system relaunch during
            // a package update). Nothing else ends this hold, and the guard
            // below swallows all input, so stop waiting after the platform's
            // own hand-over timeout has passed.
            delay(SPLASH_EXIT_GRACE_MS)
            Log.w(TAG, "no splash exit callback after ${SPLASH_EXIT_GRACE_MS}ms; starting the intro")
            app.polarbear.ComposeOverlay.markSystemSplashRemoved()
        }
    }
    LaunchedEffect(resolved, setupReady, returnRepairBlocked) {
        // Host transparency follows Compose setup completion, independently
        // of the native first-frame latch. The ambient scene is still fully
        // opaque internally and owns the controlled final 0.83 compositing.
        // A Return-screen update or repair stops Plasma, so the host turns
        // opaque again rather than showing its frozen last frame.
        currentReadyPreludeChanged(resolved && setupReady && !returnRepairBlocked)
    }

    val active = !resolved
    val treatment = if (active && Build.VERSION.SDK_INT >= 33) {
        rememberApertureTreatment { clock.value }
    } else Modifier
    val guard = if (active) {
        Modifier.clearAndSetSemantics { }
            .onPreviewKeyEvent { true }
            .pointerInput(Unit) {
                awaitPointerEventScope {
                    while (true) {
                        awaitPointerEvent(PointerEventPass.Initial).changes.forEach { it.consume() }
                    }
                }
            }
    } else Modifier
    val launchMarkModifier = remember(active) {
        Modifier
            .onGloballyPositioned { destinationBounds = it.boundsInRoot() }
            .then(if (active) Modifier.drawWithContent { } else Modifier)
    }

    val eligible = resolved && setupReady && desktopReady && !returnRepairBlocked
    val panelOpen = app.polarbear.ComposeOverlay.activePanel != null
    val workspaces by app.polarbear.Workspaces.state
    val workspaceOpening by app.polarbear.Workspaces.opening
    val workspaceSwitching = workspaceOpening != null || workspaces.switching != null
    val quietNow = quietLaunch && !returnRepairBlocked && !panelOpen
    val currentCommitted by rememberUpdatedState(onRevealCommitted)
    val currentFinished by rememberUpdatedState(onRevealFinished)
    val quietCover = remember { Animatable(1f) }
    LaunchedEffect(quietNow, eligible) {
        if (quietNow && eligible) {
            Log.i(TAG, "Portal screen hidden: fading onto the desktop without a swipe")
            // The same commit and removal a swipe ends in; the cover fades between them.
            currentCommitted()
            quietCover.animateTo(0f, tween(QUIET_FADE_MS, easing = PortalEmphasizedAccelerate))
            currentFinished()
        }
    }

    val semanticsQuiet = remember { app.polarbear.setup.components.SemanticsQuiet() }
    CompositionLocalProvider(app.polarbear.setup.components.LocalSemanticsQuiet provides semanticsQuiet) {
        PortalRevealVeil(
            eligible = eligible,
            modifier = Modifier
                .fillMaxSize()
                .graphicsLayer { alpha = if (quietNow) 0f else 1f }
                .onGloballyPositioned { rootBounds = it.boundsInRoot() }
                .then(guard)
                .quietSemanticsHost(semanticsQuiet),
            onCommitted = onRevealCommitted,
            onFinished = onRevealFinished,
            enterFromAbove = enterFromAbove,
            hintPaused = panelOpen || workspaceSwitching,
            suppressAffordance = workspaceSwitching,
            dismissSignal = dismissSignal,
            dismissGentle = dismissGentle,
        ) {
            // Keep this call at the same composition slot before/during/after intro:
            // no second screen, second fade, duplicated state or persistent capture.
            Box(Modifier.fillMaxSize().then(treatment)) {
                if (isReturn && gateNeeded) {
                    AnimatedContent(
                        targetState = !gateCleared,
                        transitionSpec = {
                            fadeIn(tween(720, delayMillis = 320, easing = PortalEmphasizedDecelerate))
                                .togetherWith(fadeOut(tween(420, easing = PortalEmphasizedAccelerate)))
                        },
                        label = "launch gate",
                    ) { gated ->
                        if (gated) {
                            PortalPrepareGate(
                                launchMarkModifier = launchMarkModifier,
                                onCleared = { gateCleared = true },
                            )
                        } else {
                            PortalReturnScreen(
                                launchMarkModifier = launchMarkModifier,
                                onReturnReady = { setupReady = true },
                                onRepairBlockedChanged = { returnRepairBlocked = it },
                            )
                        }
                    }
                } else if (isReturn) {
                    PortalReturnScreen(
                        launchMarkModifier = launchMarkModifier,
                        sessionControls = sessionControls,
                        quick = quietLaunch,
                        onReturnReady = { setupReady = true },
                        onRepairBlockedChanged = { returnRepairBlocked = it },
                    )
                } else {
                    PortalSetupScreen(
                        desktopReady = desktopReady,
                        onSetupReady = { setupReady = true },
                        launchMarkModifier = launchMarkModifier,
                    )
                }
            }
            if (active) {
                TravellingPortalMark({ rootBounds }, { destinationBounds }) { clock.value }
            }
        }
        if (quietNow) QuietLaunchCover { quietCover.value }
    }
}

private const val QUIET_FADE_MS = 320

/**
 * The hidden Portal screen's launch: the splash's charcoal and mark, held in
 * the splash's place until the desktop is ready, then faded and opened out
 * onto it.
 */
@Composable
private fun QuietLaunchCover(fraction: () -> Float) {
    val painter = portalMarkPainter(PortalColors.Ivory, PortalColors.Orange)
    val splashSize = with(LocalDensity.current) { 288.dp.toPx() }
    Canvas(
        Modifier.fillMaxSize().pointerInput(Unit) {
            awaitPointerEventScope {
                while (true) {
                    awaitPointerEvent(PointerEventPass.Initial).changes.forEach { it.consume() }
                }
            }
        },
    ) {
        val shown = fraction()
        drawRect(PortalColors.Charcoal, alpha = shown)
        val assetScale = splashSize / 1024f
        // The mark grows a little as it fades, as if the desktop came through it.
        val grow = 1f + (1f - shown) * 0.35f
        val width = (681f - 336f) * assetScale * grow
        val height = (759f - 245f) * assetScale * grow
        val centerX = size.width / 2f + ((336f + 681f) / 2f - 512f) * assetScale
        val centerY = size.height / 2f + ((245f + 759f) / 2f - 512f) * assetScale
        translate(centerX - width / 2f, centerY - height / 2f) {
            with(painter) { draw(Size(width, height), alpha = shown * shown) }
        }
    }
}

/** Geometry comes from the splash drawable viewport and the laid-out Image slot.
 * Header Image uses ContentScale.Fit with the canonical painter's 56:84 aspect.
 * Drawing that same painter here avoids a crossfade or a second visible mark.
 */
@Composable
private fun TravellingPortalMark(rootProvider: () -> Rect, headerProvider: () -> Rect, elapsed: () -> Float) {
    val painter = portalMarkPainter(PortalColors.Ivory, PortalColors.Orange)
    // Setup opens on the system theme; in light the header mark is inked in
    // charcoal, so the travelling mark takes that ink on its way there.
    val landsLight = !androidx.compose.foundation.isSystemInDarkTheme()
    val lightPainter = if (landsLight) {
        val landing = PortalColors.light()
        portalMarkPainter(landing.logoMain, landing.logoThreshold)
    } else null
    val splashSize = with(LocalDensity.current) { 288.dp.toPx() }
    val glow = remember {
        Brush.radialGradient(
            listOf(PortalColors.Orange.copy(alpha = 0.075f), PortalColors.Orange.copy(alpha = 0f)),
            center = Offset.Zero,
            radius = 1f,
        )
    }
    Canvas(Modifier.fillMaxSize()) {
        val root = rootProvider()
        val header = headerProvider()
        val time = elapsed()
        val travel = TravelEase.transform(((time - 250f) / 670f).coerceIn(0f, 1f))
        val settle = ((time - 920f) / 280f).coerceIn(0f, 1f)
        val assetScale = splashSize / 1024f
        val start = Rect(
            size.width / 2f + (336f - 512f) * assetScale,
            size.height / 2f + (245f - 512f) * assetScale,
            size.width / 2f + (681f - 512f) * assetScale,
            size.height / 2f + (759f - 512f) * assetScale,
        )
        val fittedWidth = header.height * painter.intrinsicSize.width / painter.intrinsicSize.height
        val end = if (header.width > 0f) Rect(
            header.left - root.left + (header.width - fittedWidth) / 2f,
            header.top - root.top,
            header.left - root.left + (header.width + fittedWidth) / 2f,
            header.bottom - root.top,
        ) else start
        val rect = androidx.compose.ui.geometry.lerp(start, end, travel)
        // Restrained warm emission travels with the geometry, never orbits it.
        translate(rect.center.x, rect.center.y) {
            val radius = rect.height * 0.9f
            scale(radius, radius, Offset.Zero) {
                drawCircle(glow, radius = 1f, center = Offset.Zero, alpha = (1f - settle))
            }
        }
        translate(rect.left, rect.top) {
            if (lightPainter != null) {
                with(painter) { draw(Size(rect.width, rect.height), alpha = 1f - travel) }
                with(lightPainter) { draw(Size(rect.width, rect.height), alpha = travel) }
            } else {
                with(painter) { draw(Size(rect.width, rect.height)) }
            }
        }
    }
}

@RequiresApi(33)
@Composable
private fun rememberApertureTreatment(elapsed: () -> Float): Modifier {
    // RenderNode display-list capture, never a CPU bitmap or SurfaceView capture.
    // Only the frost target is rasterized, at 1/16 of the full pixel count.
    val source = rememberGraphicsLayer()
    val frost = rememberGraphicsLayer()
    val density = LocalDensity.current.density
    val shader = remember { runCatching { RuntimeShader(PORTAL_APERTURE_SHADER) }.getOrNull() } ?: return Modifier
    val blur = remember(density) {
        RenderEffect.createBlurEffect(24f * density * CAPTURE_SCALE, 24f * density * CAPTURE_SCALE, Shader.TileMode.CLAMP)
    }
    return Modifier.drawWithContent {
        source.record { this@drawWithContent.drawContent() }
        drawLayer(source)
        val time = elapsed()
        val reveal = ApertureEase.transform(((time - 120f) / 970f).coerceIn(0f, 1f))
        val settle = ((time - 920f) / 280f).coerceIn(0f, 1f)
        val w = size.width * CAPTURE_SCALE
        val h = size.height * CAPTURE_SCALE
        val frostW = ceil(w).toInt()
        val frostH = ceil(h).toInt()
        if (frostW < 2 || frostH < 2) return@drawWithContent
        val unit = density * CAPTURE_SCALE
        shader.setFloatUniform("origin", w / 2f, h / 2f)
        shader.setFloatUniform("radius", -24f * unit + reveal * (hypot(w, h) / 2f + 64f * unit))
        shader.setFloatUniform("unit", unit)
        shader.setFloatUniform("time", time / 1000f)
        shader.setFloatUniform("settle", settle)
        // Runtime RenderEffects snapshot uniforms; renew the lightweight wrapper,
        // never the compiled shader or blur kernel. Read animation in draw only.
        frost.renderEffect = RenderEffect.createChainEffect(
            RenderEffect.createRuntimeShaderEffect(shader, "inputShader"), blur,
        ).asComposeRenderEffect()
        frost.record(size = IntSize(frostW, frostH)) {
            scale(CAPTURE_SCALE, CAPTURE_SCALE, Offset.Zero) { drawLayer(source) }
        }
        scale(1f / CAPTURE_SCALE, 1f / CAPTURE_SCALE, Offset.Zero) { drawLayer(frost) }
    }
}

// Adapted from Mejdi Hafiene's MIT RevealContentTransition / ripple displacement
// at cdb866cbc3192dba326871354b98cbf5036227e5. See third_party attribution.
// Portal: angular contour (no concentric rings), a single localized glass front,
// safe nonzero normal/edge width, premultiplied mask, charcoal frost/orange light.
private const val PORTAL_APERTURE_SHADER = """
uniform shader inputShader;
uniform float2 origin;
uniform float radius;
uniform float unit;
uniform float time;
uniform float settle;

half4 main(float2 p) {
    float2 delta = p - origin;
    float distance = length(delta);
    float angle = atan(delta.y, delta.x);
    float presence = smoothstep(0.0, 48.0 * unit, max(radius, 0.0));
    // Fixed angular lobes gently breathe; no rotating/noise object.
    float contour = sin(angle * 3.0 + 0.35) * 7.0
                  + sin(angle * 5.0 - 0.8) * 3.0
                  + sin(angle * 9.0 + sin(time * 2.4) * 0.24) * 1.4;
    float front = distance - radius - contour * unit * presence;
    float width = (9.0 + 21.0 * settle) * unit;
    float mask = smoothstep(-width, width, front);
    if (mask <= 0.0) return half4(0.0);
    float edge = exp(-abs(front) / (7.0 * unit)) * presence * (1.0 - settle);
    float2 normal = delta / max(distance, 0.001);
    float2 samplePos = p + normal * (1.6 * unit * edge);
    half3 captured = inputShader.eval(samplePos).rgb;
    half3 charcoal = half3(0.0980392, 0.1058824, 0.1098039);
    // Flat charcoal at handoff; real blurred detail becomes perceptible in the
    // initial stillness. Frost stays strong outside, sharp content is underneath.
    float detail = mix(0.0, 0.24, smoothstep(0.0, 0.12, time));
    half3 glass = mix(charcoal, captured, detail);
    float lit = 0.045 + 0.055 * pow(0.5 + 0.5 * sin(angle * 2.0 + 0.6), 2.0);
    glass += half3(0.9411765, 0.4745098, 0.2862745) * half(edge * lit);
    return half4(glass * half(mask), half(mask));
}
"""
