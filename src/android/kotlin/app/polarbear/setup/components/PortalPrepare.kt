package app.polarbear.setup.components

// One Android setting Portal cannot change itself, asked for before anything
// else because without it Android ends the desktop's processes (an install
// can die at 99%, a finished desktop closes at random). Portal notices the
// setting the moment the user returns from Settings. Skipping stays possible,
// but only behind a plain warning.
//
// The state and the pieces live here; the stage that arranges them is
// PrepareStage in SetupStages.kt, which the launch gate shows too.

import android.content.Context
import android.content.pm.ApplicationInfo
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.lerp as lerpOffset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.PathMeasure
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp as lerpColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.util.lerp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import app.polarbear.setup.PortalPalette
import androidx.compose.runtime.Stable
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.min
import kotlin.math.sin

/** Debug builds only: pretend the setting is off so the stage can be reviewed. */
private const val PREF_FORCE_PREPARE = "force_prepare"

private fun prepareForcedForTesting(context: Context): Boolean =
    (context.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) != 0 &&
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(PREF_FORCE_PREPARE, false)

/**
 * Whether the stage has anything to ask for. A flag Android does not report
 * counts as open until the user has said it is on: only a device reporting
 * "restrictions off" (or a confirmed one) skips the stage.
 */
fun setupPrepareNeeded(context: Context): Boolean =
    prepareForcedForTesting(context) || !prepareSatisfied(context)

private enum class StepPhase { Waiting, Active, Done }

/** Where the setting stands, re-read each time Portal comes back from Settings. */
@Stable
internal class PrepareState(
    val done: Boolean,
    val developerDone: Boolean,
    /**
     * Some ROMs never report the flag. Once the user has been to Settings and
     * Portal still cannot see it, their word has to be enough.
     */
    val offerManual: Boolean,
    val openAbout: () -> Unit,
    val openDeveloper: () -> Unit,
    val confirmManually: () -> Unit,
)

@Composable
internal fun rememberPrepareState(
    // Debug preview: behaves as if the setting were off and unreadable.
    preview: Boolean = false,
): PrepareState {
    val context = LocalContext.current
    val forced = remember { preview || prepareForcedForTesting(context) }
    var resumes by remember { mutableIntStateOf(0) }
    val lifecycleOwner = LocalLifecycleOwner.current
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) resumes++
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }
    val restrictionsOff = remember(resumes) { if (forced) null else childRestrictionsDisabled(context) }
    val developerOn = remember(resumes) { developerOptionsEnabled(context) }
    var visitedSettings by rememberSaveable { mutableStateOf(false) }
    var manualDone by rememberSaveable { mutableStateOf(false) }
    val done = restrictionsOff == true || manualDone
    return PrepareState(
        done = done,
        developerDone = developerOn || done,
        offerManual = (visitedSettings || preview) && !done && restrictionsOff != false,
        openAbout = {
            visitedSettings = true
            openAboutDevice(context)
        },
        openDeveloper = {
            visitedSettings = true
            openChildProcessSetting(context)
        },
        confirmManually = {
            manualDone = true
            if (!forced) rememberPrepareConfirmed(context)
        },
    )
}

internal fun prepareTitle(done: Boolean): String =
    if (done) "You’re all set" else "Desktops spawn lots of processes"

/**
 * [returning]: an installed desktop is opening rather than a first install;
 * [installing]: the install is already under way.
 */
internal fun prepareBody(done: Boolean, returning: Boolean, installing: Boolean = false): String = when {
    done && returning -> "Android now leaves the desktop’s processes alone. Head back in whenever you’re ready."
    done && installing -> "Android now leaves the desktop’s processes alone. The install carries on from here."
    done -> "Android now leaves the desktop’s processes alone. Next, choose how it looks and what’s included."
    else -> "Android ends apps that run too many of them. Lift the limit in Developer options."
}

// ---------------------------------------------------------------------------
// The picture: the Android robot picking off the desktop's processes.

/** Processes the desktop has spawned in the picture. */
private const val SNIPE_NODES = 9

/** One shot: the rifle swings on, locks, fires and lets go. */
private const val SNIPE_CYCLE_MS = 1125

/**
 * Where each process sits between the robot and the desktop: across from the
 * robot's muzzle (0) to the desktop's left edge (1), and from the top (-1) to
 * the bottom (1). Chosen so every process has a clear line of fire from the
 * rifle and a clear stem to the desktop, from phone to tablet widths.
 */
private val SnipeU = floatArrayOf(0.16f, 0.06f, 0.28f, 0.39f, 0.53f, 0.56f, 0.71f, 0.82f, 0.98f)
private val SnipeV = floatArrayOf(0.90f, -0.66f, 0.28f, -0.81f, 0.94f, -0.06f, -0.87f, 0.83f, -0.80f)

/** The order the robot works through them, swinging high and low. */
private val SnipeOrder = intArrayOf(5, 0, 6, 2, 8, 4, 1, 7, 3)

/** Each process's turn in [SnipeOrder]. */
private val SnipeTurn = IntArray(SNIPE_NODES).also { turn ->
    SnipeOrder.forEachIndexed { k, node -> turn[node] = k }
}

/** The picture keeps its proportions; a narrower canvas draws it smaller. */
private const val SNIPE_ASPECT = 2.68f

// Within one cycle: the rifle swings onto its process until AIM, locks on
// until FIRE, and the tracer lands at HIT, where the lock lets go.
private const val SNIPE_AIM = 0.40f
private const val SNIPE_FIRE = 0.58f
private const val SNIPE_HIT = 0.66f

/**
 * Cycles a shot process stays gone before the desktop starts it again, so two
 * or three are missing at any moment, and how long it takes to grow back.
 */
private const val SNIPE_GONE = 2.7f
private const val SNIPE_REGROW = 0.55f

/** Left and right, for the robot's paired parts. */
private val Sides = floatArrayOf(-1f, 1f)

/** The Android robot's green, deepened a little on a light card. */
private val AndroidGreen = Color(0xFF3DDC84)
private val AndroidGreenOnLight = Color(0xFF22B567)

private fun smooth(x: Float): Float {
    val t = x.coerceIn(0f, 1f)
    return t * t * (3f - 2f * t)
}

private fun decelerate(x: Float): Float {
    val t = 1f - x.coerceIn(0f, 1f)
    return 1f - t * t * t
}

private fun accelerate(x: Float): Float {
    val t = x.coerceIn(0f, 1f)
    return t * t
}

/** Passes 1 a little and settles back, like something popping into place. */
private fun overshoot(x: Float): Float {
    val t = x.coerceIn(0f, 1f) - 1f
    return 1f + 2.7f * t * t * t + 1.7f * t * t
}

/** 0 → 1 → 0 over [start, start + length]. */
private fun pulse(f: Float, start: Float, length: Float): Float {
    val x = (f - start) / length
    return if (x in 0f..1f) sin(x * PI.toFloat()) else 0f
}

/**
 * The Android robot on the left with a rifle, and the desktop on the right
 * with the processes it spawns on stems between them. The robot shoots them
 * down one after another while the desktop grows them back. With the setting
 * on, the robot lowers its rifle, every process returns, and a tick fills
 * the screen.
 */
@Composable
internal fun ProcessSnipe(
    done: Boolean,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
) {
    val settledState = animateFloatAsState(
        targetValue = if (done) 1f else 0f,
        animationSpec = tween(1100, easing = PortalEmphasized),
        label = "snipe settled",
    )
    val checkState = animateFloatAsState(
        targetValue = if (done) 1f else 0f,
        animationSpec = tween(560, delayMillis = 620, easing = PortalEmphasizedDecelerate),
        label = "snipe check",
    )
    // The clock stops once the picture has settled, so a finished stage stays still.
    val animating by remember(done) { derivedStateOf { !done || settledState.value < 0.999f } }
    val clockState: State<Float> = if (animating) {
        rememberInfiniteTransition(label = "snipe clock").animateFloat(
            initialValue = 0f,
            targetValue = SNIPE_NODES.toFloat(),
            animationSpec = infiniteRepeatable(tween(SNIPE_NODES * SNIPE_CYCLE_MS, easing = LinearEasing)),
            label = "snipe cycle",
        )
    } else {
        remember { mutableFloatStateOf(0f) }
    }
    val dashDensity = LocalDensity.current
    val dash = remember(dashDensity) {
        val on = with(dashDensity) { 3.dp.toPx() }
        PathEffect.dashPathEffect(floatArrayOf(on, on))
    }
    val bodyPath = remember { Path() }
    val tickPath = remember { Path() }
    val shownPath = remember { Path() }
    val measure = remember { PathMeasure() }
    val description = if (done) {
        "The Android robot has lowered its rifle and leaves the desktop’s processes running"
    } else {
        "The Android robot shooting down the desktop’s processes one by one"
    }
    Canvas(modifier.semantics { contentDescription = description }) {
        val settled = settledState.value
        val check = checkState.value
        val clock = clockState.value
        val h = min(size.height, size.width / SNIPE_ASPECT)
        val w = h * SNIPE_ASPECT
        val unit = density
        val ink = palette.textPrimary
        val accent = palette.accent
        val card = lerpColor(palette.surfaceTop, palette.surfaceBottom, 0.5f).compositeOver(palette.background)
        val green = if (palette.isDark) AndroidGreen else AndroidGreenOnLight
        val line = 1.4f * unit

        translate(left = (size.width - w) / 2f, top = (size.height - h) / 2f) {
            // The robot, standing on the left.
            val bw = h * 0.28f
            val bx = h * 0.03f + bw / 2f
            val feet = h * 0.84f
            val bodyBottom = feet - bw * 0.26f
            val bodyTop = bodyBottom - bw * 0.80f
            val headBase = bodyTop - bw * 0.05f
            val shoulder = Offset(bx + bw * 0.60f, bodyTop + bw * 0.16f)
            val rifle = h * 0.40f

            // The desktop, standing on the right.
            val hw = h * 0.22f
            val hh = h * 0.15f
            val screen = Offset(w - hw - h * 0.03f, h * 0.50f)

            val left = shoulder.x + rifle + h * 0.12f
            val right = screen.x - hw + h * 0.04f
            val radius = h * 0.045f
            fun nodeAt(i: Int) = Offset(left + SnipeU[i] * (right - left), h * 0.5f + SnipeV[i] * h * 0.38f)

            if (settled > 0.01f) {
                val halo = h * 0.5f
                drawCircle(
                    brush = Brush.radialGradient(
                        colors = listOf(palette.glow.copy(alpha = 0.30f * settled), Color.Transparent),
                        center = screen,
                        radius = halo,
                    ),
                    radius = halo,
                    center = screen,
                )
            }

            for (i in 0 until SNIPE_NODES) {
                val at = nodeAt(i)
                val age = ((clock - SnipeTurn[i] - SNIPE_HIT) % SNIPE_NODES + SNIPE_NODES) % SNIPE_NODES
                val shot = age < SNIPE_GONE
                val regrow = ((age - SNIPE_GONE) / SNIPE_REGROW).coerceIn(0f, 1f)
                // With the setting on, the missing ones grow back one after another.
                val back = ((settled - i * 0.045f) / 0.6f).coerceIn(0f, 1f)
                val stem = lerp(
                    if (shot) 1f - accelerate(age / 0.28f) else decelerate(regrow / 0.6f),
                    1f,
                    decelerate(back),
                )
                val scale = lerp(
                    when {
                        shot && age < 0.10f -> lerp(1f, 1.5f, decelerate(age / 0.10f))
                        shot -> lerp(1.5f, 0f, accelerate((age - 0.10f) / 0.24f))
                        else -> overshoot((regrow - 0.45f) / 0.55f)
                    },
                    1f,
                    overshoot(back),
                )
                val hit = if (shot) (1f - (age - 0.10f) / 0.30f).coerceIn(0f, 1f) * (1f - settled) else 0f

                // The stem leaves the desktop's edge and stops short of its process.
                val d = at - screen
                val u = d / d.getDistance()
                val reach = min(hw / abs(u.x).coerceAtLeast(1e-3f), hh / abs(u.y).coerceAtLeast(1e-3f))
                val from = screen + u * (reach + 3f * unit)
                val to = at - u * (radius + 3f * unit)
                if (stem > 0.01f) {
                    val stemColor = lerpColor(
                        lerpColor(ink.copy(alpha = 0.24f), accent.copy(alpha = 0.6f), hit),
                        accent.copy(alpha = 0.5f),
                        settled,
                    )
                    drawLine(stemColor, from, lerpOffset(from, to, stem), 1.3f * unit, StrokeCap.Round)
                }

                // The hit: a ring and a few shards fly off as the process goes.
                if (shot && age < 0.5f && settled < 0.99f) {
                    val e = age / 0.5f
                    val fade = (1f - e) * (1f - settled)
                    val spread = decelerate(e)
                    drawCircle(
                        accent.copy(alpha = 0.6f * fade),
                        radius = radius * (1.2f + 2.4f * spread),
                        center = at,
                        style = Stroke(1.2f * unit),
                    )
                    for (j in 0 until 6) {
                        val a = Math.toRadians((j * 60 + 18 + i * 23).toDouble())
                        val ray = Offset(cos(a).toFloat(), sin(a).toFloat())
                        val near = radius * (1.1f + 2.0f * spread)
                        val far = near + radius * 0.9f * (1f - e)
                        drawLine(accent.copy(alpha = fade), at + ray * near, at + ray * far, line, StrokeCap.Round)
                    }
                }

                if (scale > 0.01f) {
                    val nodeColor = lerpColor(lerpColor(ink.copy(alpha = 0.85f), accent, hit), accent, settled)
                    drawCircle(nodeColor, radius = radius * scale, center = at)
                }
            }

            // The desktop: a monitor with a panel along the foot of its screen.
            val frame = lerpColor(ink.copy(alpha = 0.85f), accent, settled)
            val corner = CornerRadius(h * 0.035f)
            val topLeft = Offset(screen.x - hw, screen.y - hh)
            val body = Size(hw * 2f, hh * 2f)
            drawRoundRect(lerpColor(ink.copy(alpha = 0.05f), palette.accentFill, settled), topLeft, body, corner)
            drawRoundRect(frame, topLeft, body, corner, style = Stroke(1.6f * unit))
            val panel = 1f - settled
            if (panel > 0.01f) {
                val y = screen.y + hh - 5f * unit
                drawLine(ink.copy(alpha = 0.35f * panel), Offset(screen.x - hw + 5f * unit, y), Offset(screen.x + hw - 5f * unit, y), 1.6f * unit, StrokeCap.Round)
            }
            val foot = screen.y + hh + h * 0.09f
            drawLine(frame, Offset(screen.x, screen.y + hh), Offset(screen.x, foot), 1.6f * unit, StrokeCap.Round)
            drawLine(frame, Offset(screen.x - h * 0.10f, foot), Offset(screen.x + h * 0.10f, foot), 1.6f * unit, StrokeCap.Round)

            if (check > 0.01f) {
                tickPath.reset()
                tickPath.moveTo(screen.x - hw * 0.26f, screen.y + hh * 0.02f)
                tickPath.lineTo(screen.x - hw * 0.06f, screen.y + hh * 0.36f)
                tickPath.lineTo(screen.x + hw * 0.30f, screen.y - hh * 0.34f)
                measure.setPath(tickPath, false)
                shownPath.reset()
                measure.getSegment(0f, measure.length * check, shownPath, true)
                drawPath(
                    path = shownPath,
                    color = palette.onAccent,
                    style = Stroke(2.4f * unit, cap = StrokeCap.Round, join = StrokeJoin.Round),
                )
            }

            // Where the rifle points: it swings from the last process onto
            // this one, and with the setting on it drops to the ground.
            val k = clock.toInt()
            val f = clock - k
            val target = nodeAt(SnipeOrder[k % SNIPE_NODES])
            val previous = nodeAt(SnipeOrder[(k + SNIPE_NODES - 1) % SNIPE_NODES])
            fun aimAt(p: Offset) = atan2(p.y - shoulder.y, p.x - shoulder.x)
            val aiming = lerp(aimAt(previous), aimAt(target), smooth(f / SNIPE_AIM))
            val aim = lerp(aiming, (PI / 2).toFloat(), smooth(settled))
            val dir = Offset(cos(aim), sin(aim))
            val kick = pulse(f, SNIPE_FIRE, 0.16f) * (1f - settled)
            val lockIn = decelerate((f - SNIPE_AIM) / (SNIPE_FIRE - SNIPE_AIM))
            val lockOut = decelerate((f - SNIPE_HIT) / 0.12f)
            val lock = (lockIn - lockOut).coerceIn(0f, 1f)
            val firing = (1f - settled * 2.2f).coerceIn(0f, 1f)
            val muzzle = shoulder + dir * (rifle - kick * 2.5f * unit)

            // The laser sight and the lock on the process.
            if (lock * firing > 0.01f) {
                val ring = radius * lerp(3.2f, 2.2f, lockIn)
                val reachTarget = target - dir * ring
                drawLine(
                    accent.copy(alpha = 0.45f * lock * firing),
                    muzzle,
                    reachTarget,
                    unit,
                    StrokeCap.Round,
                    pathEffect = dash,
                )
                val lockColor = accent.copy(alpha = lock * firing)
                drawCircle(lockColor, radius = ring, center = target, style = Stroke(line))
                for (j in 0 until 4) {
                    val ray = when (j) {
                        0 -> Offset(1f, 0f)
                        1 -> Offset(0f, 1f)
                        2 -> Offset(-1f, 0f)
                        else -> Offset(0f, -1f)
                    }
                    drawLine(lockColor, target + ray * (ring * 0.62f), target + ray * (ring * 1.32f), line, StrokeCap.Round)
                }
            }

            // The shot: a flash at the muzzle and a tracer to the process.
            if (firing > 0.01f && f >= SNIPE_FIRE && f < SNIPE_HIT) {
                val q = (f - SNIPE_FIRE) / (SNIPE_HIT - SNIPE_FIRE)
                val head = lerpOffset(muzzle, target, q)
                val tail = lerpOffset(muzzle, target, (q - 0.35f).coerceAtLeast(0f))
                drawLine(accent.copy(alpha = 0.30f * firing), tail, head, 5f * unit, StrokeCap.Round)
                drawLine(lerpColor(accent, Color.White, 0.5f).copy(alpha = firing), tail, head, 1.8f * unit, StrokeCap.Round)
            }
            val flash = pulse(f, SNIPE_FIRE, 0.09f) * firing
            if (flash > 0.01f) {
                drawCircle(accent.copy(alpha = 0.85f * flash), radius = 3.6f * unit * flash, center = muzzle)
                for (j in -1..1) {
                    val a = aim + j * 0.55f
                    val ray = Offset(cos(a), sin(a))
                    drawLine(accent.copy(alpha = flash), muzzle + ray * (2f * unit), muzzle + ray * ((3f + 5f * flash) * unit), line, StrokeCap.Round)
                }
            }

            // The robot, glancing where it aims.
            val look = dir * (0.9f * unit * (1f - settled))
            drawArc(green, 180f, 180f, useCenter = true, topLeft = Offset(bx - bw / 2f, headBase - bw / 2f), size = Size(bw, bw))
            for (side in Sides) {
                drawLine(
                    green,
                    Offset(bx + side * bw * 0.20f, headBase - bw * 0.40f),
                    Offset(bx + side * bw * 0.31f, headBase - bw * 0.63f),
                    bw * 0.05f,
                    StrokeCap.Round,
                )
                drawCircle(card, radius = bw * 0.055f, center = Offset(bx + side * bw * 0.20f, headBase - bw * 0.24f) + look)
            }
            bodyPath.reset()
            bodyPath.addRoundRect(
                RoundRect(
                    left = bx - bw / 2f,
                    top = bodyTop,
                    right = bx + bw / 2f,
                    bottom = bodyBottom,
                    topLeftCornerRadius = CornerRadius(bw * 0.05f),
                    topRightCornerRadius = CornerRadius(bw * 0.05f),
                    bottomRightCornerRadius = CornerRadius(bw * 0.16f),
                    bottomLeftCornerRadius = CornerRadius(bw * 0.16f),
                ),
            )
            drawPath(bodyPath, green)
            val limb = bw * 0.19f
            for (side in Sides) {
                drawRoundRect(
                    green,
                    Offset(bx + side * bw * 0.20f - limb / 2f, bodyBottom - limb),
                    Size(limb, bw * 0.26f + limb),
                    CornerRadius(limb / 2f),
                )
            }
            // The free arm hangs at the robot's side, as the other does once the rifle is down.
            drawRoundRect(
                green,
                Offset(bx - bw / 2f - bw * 0.10f - limb / 2f, shoulder.y - limb / 2f),
                Size(limb, bw * 0.60f),
                CornerRadius(limb / 2f),
            )
            // The rifle and the arm holding it, turned to the aim and kicked back by the shot.
            val gun = ink.copy(alpha = 0.88f * (1f - settled * 1.4f).coerceIn(0f, 1f))
            rotate(degrees = Math.toDegrees(aim.toDouble()).toFloat(), pivot = shoulder) {
                translate(left = -kick * 2.5f * unit) {
                    val o = shoulder
                    fun part(x0: Float, y0: Float, x1: Float, y1: Float, round: Float) = drawRoundRect(
                        gun,
                        Offset(o.x + h * x0, o.y + h * y0),
                        Size(h * (x1 - x0), h * (y1 - y0)),
                        CornerRadius(h * round),
                    )
                    if (gun.alpha > 0.01f) {
                        part(-0.03f, -0.016f, 0.06f, 0.040f, 0.012f) // stock, dropping below the arm
                        part(0.00f, -0.030f, 0.22f, 0.022f, 0.010f) // receiver
                        part(0.135f, 0.010f, 0.17f, 0.064f, 0.008f) // magazine
                        part(0.21f, -0.015f, 0.40f, 0.003f, 0.006f) // barrel
                        part(0.375f, -0.020f, 0.40f, 0.008f, 0.004f) // muzzle
                        part(0.08f, -0.042f, 0.095f, -0.026f, 0.002f) // scope mounts
                        part(0.135f, -0.042f, 0.15f, -0.026f, 0.002f)
                        part(0.05f, -0.070f, 0.18f, -0.040f, 0.015f) // scope
                    }
                    // The hand grips the receiver, which shows past it with the magazine.
                    // Lowered, it matches the free arm.
                    val reach = bw * lerp(0.46f, 0.60f, settled)
                    drawRoundRect(green, Offset(o.x - limb / 2f, o.y - limb / 2f), Size(reach, limb), CornerRadius(limb / 2f))
                }
            }
        }
    }
}

/** The two steps, each opening the Settings page it needs. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun PrepareSteps(
    state: PrepareState,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
) {
    val developerDone = state.developerDone
    val done = state.done
    Column(modifier = modifier) {
        PrepareStep(
            number = 1,
            title = "Turn on Developer options",
            body = "Open About device and tap Build number 7 times.",
            phase = if (developerDone) StepPhase.Done else StepPhase.Active,
            isLast = false,
            palette = palette,
        ) {
            ChecklistButton("Open About device", emphasized = true, onClick = state.openAbout, palette = palette)
        }
        PrepareStep(
            number = 2,
            title = "Disable child process restrictions",
            body = "Find it in Developer options and switch it on.",
            waitingHint = "Unlocks after step 1",
            phase = when {
                done -> StepPhase.Done
                developerDone -> StepPhase.Active
                else -> StepPhase.Waiting
            },
            isLast = true,
            palette = palette,
        ) {
            // The final step has no connector rail beneath it and needs no
            // intrinsic-height pass, so a wrapping row keeps both actions side
            // by side in landscape while stacking cleanly on narrow portraits.
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                ChecklistButton("Open Developer options", emphasized = true, onClick = state.openDeveloper, palette = palette)
                if (state.offerManual) {
                    ChecklistButton("I’ve turned it on", emphasized = false, onClick = state.confirmManually, palette = palette)
                }
            }
        }
    }
}

@Composable
private fun PrepareStep(
    number: Int,
    title: String,
    body: String,
    phase: StepPhase,
    isLast: Boolean,
    palette: PortalPalette,
    waitingHint: String? = null,
    actions: @Composable () -> Unit,
) {
    val railFill = animateFloatAsState(
        targetValue = if (phase == StepPhase.Done) 1f else 0f,
        animationSpec = tween(700, delayMillis = 300, easing = PortalEmphasized),
        label = "step rail",
    )
    Row(modifier = if (!isLast) Modifier.height(IntrinsicSize.Min) else Modifier) {
        Column(
            modifier = if (!isLast) Modifier.width(26.dp).fillMaxHeight() else Modifier.width(26.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            StepBadge(number = number, phase = phase, palette = palette)
            if (!isLast) {
                Box(
                    modifier = Modifier
                        .padding(vertical = 5.dp)
                        .width(2.dp)
                        .weight(1f)
                        .clip(CircleShape)
                        .background(palette.surfaceBorder)
                        .drawBehind {
                            val h = size.height * railFill.value.coerceIn(0f, 1f)
                            if (h > 0f) drawRect(palette.accentFill, size = Size(size.width, h))
                        },
                )
            }
        }
        Spacer(Modifier.width(14.dp))
        Column(Modifier.weight(1f).padding(bottom = if (isLast) 0.dp else 14.dp)) {
            Text(
                text = title,
                modifier = Modifier.padding(top = 3.dp),
                fontSize = 14.sp,
                fontWeight = FontWeight.SemiBold,
                color = if (phase == StepPhase.Waiting) palette.textMuted else palette.textPrimary,
            )
            AnimatedVisibility(
                visible = phase == StepPhase.Active,
                enter = fadeIn(tween(320, delayMillis = 140)) +
                    expandVertically(tween(440, easing = PortalEmphasized)),
                exit = fadeOut(tween(160)) + shrinkVertically(tween(320, easing = PortalEmphasized)),
            ) {
                Column {
                    Spacer(Modifier.height(2.dp))
                    Text(text = body, fontSize = 12.sp, lineHeight = 16.sp, color = palette.textMuted)
                    Spacer(Modifier.height(10.dp))
                    actions()
                }
            }
            AnimatedVisibility(
                visible = phase == StepPhase.Waiting && waitingHint != null,
                enter = fadeIn(tween(240)),
                exit = fadeOut(tween(140)),
            ) {
                Text(text = waitingHint.orEmpty(), fontSize = 12.sp, color = palette.textMuted)
            }
            AnimatedVisibility(
                visible = phase == StepPhase.Done,
                enter = fadeIn(tween(320, delayMillis = 240)) +
                    expandVertically(tween(320, delayMillis = 240, easing = PortalEmphasized)),
                exit = fadeOut(tween(140)),
            ) {
                Text(
                    text = "Done",
                    fontSize = 12.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.accentText,
                )
            }
        }
    }
}

@Composable
private fun ActiveBadgePing(accent: Color) {
    val ping = rememberInfiniteTransition(label = "badge ping").animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(tween(1900, easing = PortalEmphasized)),
        label = "badge ping",
    )
    Canvas(Modifier.size(26.dp)) {
        val p = ping.value
        drawCircle(
            color = accent.copy(alpha = (1f - p) * 0.5f),
            radius = size.minDimension / 2f * (1f + 0.65f * p),
            style = Stroke(1.5.dp.toPx()),
        )
    }
}

@Composable
private fun StepBadge(number: Int, phase: StepPhase, palette: PortalPalette) {
    val done = phase == StepPhase.Done
    val active = phase == StepPhase.Active
    val fill = animateFloatAsState(
        targetValue = if (done) 1f else 0f,
        animationSpec = tween(420, easing = PortalEmphasized),
        label = "badge fill",
    )
    val tick = animateFloatAsState(
        targetValue = if (done) 1f else 0f,
        animationSpec = tween(420, delayMillis = 160, easing = PortalEmphasizedDecelerate),
        label = "badge tick",
    )
    val tickPath = remember { Path() }
    val shownPath = remember { Path() }
    val measure = remember { PathMeasure() }
    Box(Modifier.size(26.dp), contentAlignment = Alignment.Center) {
        if (active) ActiveBadgePing(palette.accent)
        Box(
            modifier = Modifier
                .size(26.dp)
                .clip(CircleShape)
                .drawBehind {
                    drawRect(palette.accentFill, alpha = fill.value)
                    accentLight(fill.value)
                }
                .border(
                    1.dp,
                    if (done) Color.Transparent else if (active) palette.accent else palette.surfaceBorder,
                    CircleShape,
                ),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = number.toString(),
                modifier = Modifier.graphicsLayer { alpha = 1f - tick.value },
                fontSize = 13.sp,
                fontWeight = FontWeight.SemiBold,
                color = if (active) palette.textPrimary else palette.textMuted,
            )
            Canvas(Modifier.size(12.dp)) {
                val t = tick.value
                if (t <= 0.01f) return@Canvas
                tickPath.reset()
                tickPath.moveTo(size.width * 0.10f, size.height * 0.55f)
                tickPath.lineTo(size.width * 0.40f, size.height * 0.84f)
                tickPath.lineTo(size.width * 0.92f, size.height * 0.18f)
                measure.setPath(tickPath, false)
                shownPath.reset()
                measure.getSegment(0f, measure.length * t, shownPath, true)
                drawPath(
                    path = shownPath,
                    color = palette.onAccent,
                    style = Stroke(2.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
                )
            }
        }
    }
}

/** What skipping costs, with the way back first. */
@Composable
internal fun PrepareSkipWarning(
    palette: PortalPalette,
    returning: Boolean,
    modifier: Modifier = Modifier,
    onBack: () -> Unit,
    onSkip: () -> Unit,
) {
    val shape = RoundedCornerShape(20.dp)
    Column(
        modifier = modifier
            .fillMaxWidth()
            .clip(shape)
            .background(palette.accent.copy(alpha = 0.08f))
            .border(1.dp, palette.accent.copy(alpha = 0.40f), shape)
            .padding(horizontal = 18.dp, vertical = 16.dp),
    ) {
        Text(
            text = if (returning) "Your desktop can close at random" else "Setup can stop at 99%",
            fontSize = 14.sp,
            fontWeight = FontWeight.SemiBold,
            color = palette.textPrimary,
        )
        Spacer(Modifier.height(4.dp))
        Text(
            text = if (returning) {
                "Without this setting Android may end the desktop’s processes, closing apps or the " +
                    "whole desktop mid-use. You can turn it on later; Portal will ask again next time."
            } else {
                "Without this setting Android may end the desktop’s processes while Portal installs, " +
                    "and a finished desktop can close at random. You can turn it on later, but you may " +
                    "have to retry the install."
            },
            fontSize = 12.sp,
            lineHeight = 16.sp,
            color = palette.textMuted,
        )
        Spacer(Modifier.height(12.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            ChecklistButton("Go back", emphasized = true, onClick = onBack, palette = palette)
            ChecklistButton("Skip anyway", emphasized = false, onClick = onSkip, palette = palette)
        }
    }
}
