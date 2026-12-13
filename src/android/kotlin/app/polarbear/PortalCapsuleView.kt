package app.polarbear

import android.annotation.SuppressLint
import android.os.Build
import android.view.InputDevice
import android.view.MotionEvent
import android.view.PointerIcon
import android.view.VelocityTracker
import android.view.View
import android.view.ViewConfiguration
import android.widget.FrameLayout
import androidx.annotation.RequiresApi
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.spring
import androidx.compose.runtime.*
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.AndroidUiDispatcher
import androidx.compose.ui.platform.ComposeView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import kotlinx.coroutines.*

internal enum class UtilityPage {
    Dock, Menu, Keyboard, Gaming, Settings;

    val isSettings get() = this == Gaming || this == Settings
}

/** The host is transparent outside its actual controls; guest touches pass through. */
@SuppressLint("ViewConstructor")
internal class PortalCapsuleView(
    private val host: PortalActivity,
    private val onPositionChanged: (Float, Float) -> Unit,
    private val onSizeChanged: () -> Unit,
    private val onOpen: (String?) -> Unit,
    private val onEditController: () -> Unit,
    private val onToggleController: () -> Unit,
) : FrameLayout(host) {
    private val density get() = resources.displayMetrics.density
    private val slop = ViewConfiguration.get(host).scaledTouchSlop
    private var scope = CoroutineScope(AndroidUiDispatcher.Main + SupervisorJob())
    private val anchor = Animatable(Offset.Zero, Offset.VectorConverter)
    private var settle: Job? = null
    private var settleTarget = Offset.Zero
    private var settleSaves = false
    private var settleHeld = false
    private var tracker: VelocityTracker? = null
    private var down = Offset.Zero
    private var dragStart = Offset.Zero
    private var chord = false
    private var dragEligible = false
    private var touchOwned = false
    private var hoverOwned = false
    private var settledPage: UtilityPage? = null
    private val inputOwner = Any()
    private var presentationId by mutableIntStateOf(0)
    private var pendingAction: (() -> Unit)? = null
    private var dragPoint by mutableStateOf(Offset.Zero)
    private var freeMotion by mutableStateOf(false)
    private var ready by mutableStateOf(false)
    private var page by mutableStateOf(UtilityPage.Dock)
    private var area by mutableStateOf(UtilityMenuGeometry.Area(0f,0f,0f,0f))
    private var dockRight by mutableStateOf(true)
    var dragging by mutableStateOf(false); private set
    private var highRefresh: Boolean? = null
    private var hubBounds = android.graphics.RectF()
    private var keyboardBounds = android.graphics.RectF()
    private val exclusionRect = android.graphics.Rect()
    private val exclusionList = listOf(exclusionRect)
    private var lastExclusion = android.graphics.Rect()
    private var keyboardMinimized by mutableStateOf(false)
    // The phone's touchpad page has its own buttons for these pages: the tab
    // hides, and each page comes from and goes back to the button that opened it.
    private var dockHidden by mutableStateOf(false)
    private var padAnchor: Offset? = null
    // The button a page grows out of and closes back into, whose face the
    // capsule wears in its place; null for one that looks like no button.
    private var padFace by mutableStateOf<PadFace?>(null)
    // The touchpad's Portal button: where the capsule waits between pages.
    private var homeAnchor: Offset? = null
    private var homeFace: PadFace? = null
    // A settings page opened straight from one of those buttons (the
    // controller's) closes back into it rather than into the menu.
    private var closesToPad = false
    // Opened in place of Android's keyboard, so it also leaves with the text focus.
    private var keyboardForText = false
    // The user minimised that keyboard: it returns as the chip until they tap it or close it.
    private var textKeyboardTucked = false
    private val composition = ComposeView(context).apply {
        setContent { app.polarbear.setup.PortalTheme {
            app.polarbear.setup.components.PortalUiDensity {
            UtilityRoundtable(host, ready, page, presentationId, { if (dragging) dragPoint else anchor.value }, area,
                dockRight, { dragging }, directPosition = { freeMotion }, dockHidden = dockHidden,
                padFace = padFace, standingIn = { TouchControls.padStandIn.value != null },
                onHub = { if (page == UtilityPage.Dock) reveal() else dismiss() },
                onAction = { action -> when (action) {
                    "settings" -> changePage(UtilityPage.Settings)
                    "keyboard" -> changePage(UtilityPage.Keyboard)
                    "controller" -> onToggleController()
                    "game" -> changePage(UtilityPage.Gaming)
                    "report" -> { app.polarbear.PortalReport.graphicsSnapshot(); handoff { onOpen(action) } }
                    else -> handoff { onOpen(null) }
                } },
                onBack = { if (closesToPad) dismiss() else changePage(UtilityPage.Menu) }, onOutside = { dismiss() },
                onAnimating = { if (isAttachedToWindow) updateFrameRate(it) },
                onHubBounds = {
                    hubBounds = it
                    updateGestureExclusion()
                },
                onKeyboardBounds = { keyboardBounds = it },
                onEditController = { handoff(onEditController) },
                keyboardMinimized = keyboardMinimized,
                onKeyboardMinimized = { minimized ->
                    if (keyboardMinimized != minimized) {
                        keyboardMinimized = minimized
                        keyboardBounds.setEmpty()
                    }
                    if (keyboardForText) textKeyboardTucked = minimized
                },
                onClose = { textKeyboardTucked = false; pendingAction = null; requestPage(UtilityPage.Dock) },
                onSettled = ::onPresentationSettled)
        } } }
    }
    init {
        clipChildren = false; clipToPadding = false
        addView(composition, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
        ViewCompat.setOnApplyWindowInsetsListener(this) { _, insets ->
            val previous = area
            updateArea(insets)
            if (area != previous) post { if (isAttachedToWindow) onSizeChanged() }
            insets
        }
    }
    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        if (!scope.isActive) scope = CoroutineScope(AndroidUiDispatcher.Main + SupervisorJob())
        post { if (isAttachedToWindow) onSizeChanged() }
    }
    private fun updateArea(insets: WindowInsetsCompat? = ViewCompat.getRootWindowInsets(this)) {
        val bars = insets?.getInsetsIgnoringVisibility(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
        val left = bars?.left ?: 0
        val top = bars?.top ?: 0
        val right = (width - (bars?.right ?: 0)).coerceAtLeast(left)
        val bottomInset = maxOf(bars?.bottom ?: 0, insets?.getInsets(WindowInsetsCompat.Type.ime())?.bottom ?: 0)
        val bottom = (height - bottomInset).coerceAtLeast(top)
        area = UtilityMenuGeometry.Area(left.toFloat(), top.toFloat(), right.toFloat(), bottom.toFloat())
    }
    private fun updateGestureExclusion() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
        if (page == UtilityPage.Dock && !dockHidden && !hubBounds.isEmpty) {
            val pad = (8 * density).toInt()
            exclusionRect.set(
                (hubBounds.left.toInt() - pad).coerceAtLeast(0),
                (hubBounds.top.toInt() - pad).coerceAtLeast(0),
                (hubBounds.right.toInt() + pad).coerceAtMost(width.coerceAtLeast(0)),
                (hubBounds.bottom.toInt() + pad).coerceAtMost(height.coerceAtLeast(0)),
            )
            if (exclusionRect != lastExclusion) {
                lastExclusion.set(exclusionRect)
                ViewCompat.setSystemGestureExclusionRects(this, exclusionList)
            }
        } else if (!lastExclusion.isEmpty) {
            lastExclusion.setEmpty()
            ViewCompat.setSystemGestureExclusionRects(this, emptyList())
        }
    }
    fun place(centerFraction: Float, topFraction: Float) {
        if (width <= 0 || height <= 0 || dragging) return
        updateArea()
        freeMotion = false
        if (dockHidden) { snapToPadAnchor(); return }
        dockRight = !centerFraction.isFinite() || centerFraction >= 0.5f
        val y = if (topFraction.isFinite() && topFraction >= 0f) topFraction * height else area.top + area.height * 0.24f
        val target = UtilityMenuGeometry.dock(area, dockRight, y, density, resources.configuration.fontScale)
        settle?.cancel()
        val destination = Offset(target.x,target.y)
        settleTarget = destination; settleSaves = false; settleHeld = false
        settle = scope.launch {
            if (!ready) { anchor.snapTo(destination); ready = true }
            else anchor.animateTo(destination, spring(dampingRatio = 0.88f, stiffness = 230f))
        }
    }
    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w,h,oldw,oldh)
        if (dragging) { dragging = false; recycleTracker() }
        updateArea(); onSizeChanged()
    }
    override fun onConfigurationChanged(configuration: android.content.res.Configuration) {
        super.onConfigurationChanged(configuration)
        updateArea()
        if (!dragging) onSizeChanged()
    }
    private fun changePage(next: UtilityPage) {
        if (next != UtilityPage.Dock && !SessionControls.acquireUtility(inputOwner)) return
        pendingAction = null
        freeMotion = false
        requestPage(next)
        if (next == UtilityPage.Menu || next.isSettings) composition.requestFocus() else composition.clearFocus()
    }
    private fun requestPage(next: UtilityPage) {
        if (!next.isSettings) closesToPad = false
        if (next != page) {
            TouchControls.cancelInput()
            SessionControls.setDesktopKeyboard(next == UtilityPage.Keyboard)
            if (next != UtilityPage.Keyboard) {
                keyboardMinimized = false
                keyboardForText = false
                keyboardBounds.setEmpty()
            }
        }
        presentationId++
        settledPage = null
        page = next
        updateGestureExclusion()
        // A page growing out of a touchpad button: the capsule is that button,
        // wearing its face, until the page has closed back into it.
        if (dockHidden && next != UtilityPage.Dock && TouchControls.padStandIn.value == null)
            TouchControls.padStandIn.value = padFace?.glyph
        // The touchpad page's buttons come back while this one closes into
        // them, not once it has finished and let go of input.
        SessionControls.utilityPageChanged(next != UtilityPage.Dock)
    }
    private fun onPresentationSettled(settled: UtilityPage, request: Int) {
        // An old Dock completion can arrive after a new Menu request, even
        // before Compose has observed that request. It owns no later input.
        if (!isAttachedToWindow || request != presentationId || settled != page || dragging || freeMotion) return
        settledPage = settled
        if (settled == UtilityPage.Dock) {
            if (dockHidden) {
                // Closed back into its button, which takes over in the same frame
                // the capsule goes. Out of sight, it then waits at the Portal button.
                TouchControls.padStandIn.value = null
                homeAnchor?.let { padAnchor = it }
                padFace = homeFace
                snapToPadAnchor()
            }
            val action = pendingAction.also { pendingAction = null }
            try { action?.invoke() } finally { releaseInput() }
        }
    }
    /**
     * Hides the edge tab; its pages open from the touchpad's buttons. Between
     * them it waits at the Portal button ([face]) at ([x], [y]).
     */
    fun hideDockAt(x: Float, y: Float, face: PadFace?) {
        homeAnchor = Offset(x, y)
        homeFace = face
        dockHidden = true
        // A page out, or still closing, keeps heading for the button it came
        // from and keeps its face; the touchpad's buttons move as they come back
        // around it, and following them sent it to the wrong one. It moves over
        // once it has closed.
        if (TouchControls.padStandIn.value != null) return
        padAnchor = homeAnchor
        if (page == UtilityPage.Dock) padFace = face
        if (page == UtilityPage.Dock && settledPage == UtilityPage.Dock && width > 0 && height > 0) snapToPadAnchor()
    }

    /** The touchpad page left: the tab returns to its edge. */
    fun showDock() {
        if (!dockHidden) return
        dockHidden = false
        padAnchor = null
        homeAnchor = null
        homeFace = null
        padFace = null
        TouchControls.padStandIn.value = null
        if (width > 0 && height > 0) onSizeChanged()
    }

    /**
     * Opens [next] out of the touchpad button at ([x], [y]), which looks like
     * [face]; it closes back into it.
     */
    fun openFrom(next: UtilityPage, x: Float, y: Float, face: PadFace?) {
        if (dockHidden && page == UtilityPage.Dock && !dragging) {
            if (TouchControls.padStandIn.value != face?.glyph) TouchControls.padStandIn.value = null
            padAnchor = Offset(x, y)
            padFace = face
            snapToPadAnchor()
        }
        if (next == UtilityPage.Keyboard) keyboardForText = false
        changePage(next)
        if (page == next) closesToPad = dockHidden && next.isSettings
    }

    private fun snapToPadAnchor() {
        val point = padAnchor ?: return
        if (page != UtilityPage.Dock || dragging) return
        updateArea()
        settle?.cancel()
        settleTarget = point; settleSaves = false; settleHeld = false
        // Undispatched, so a page opened right after starts from this point.
        settle = scope.launch(start = CoroutineStart.UNDISPATCHED) { anchor.snapTo(point); ready = true }
    }

    /**
     * "Hide capsule": the tab is out of sight, as for the touchpad page, and
     * waits where it would sit ([centerFraction], [topFraction] as in [place])
     * so its pages still grow from there.
     */
    fun hideInPlace(centerFraction: Float, topFraction: Float) {
        if (width <= 0 || height <= 0 || dragging) return
        updateArea()
        freeMotion = false
        dockRight = !centerFraction.isFinite() || centerFraction >= 0.5f
        val y = if (topFraction.isFinite() && topFraction >= 0f) topFraction * height else area.top + area.height * 0.24f
        val target = UtilityMenuGeometry.dock(area, dockRight, y, density, resources.configuration.fontScale)
        hideDockAt(target.x, target.y, null)
        // Nothing has settled yet on a fresh capsule, which hideDockAt waits for.
        if (TouchControls.padStandIn.value == null) snapToPadAnchor()
    }

    /** Whether a page can open now: placed, at rest and not being dragged. */
    val canOpen: Boolean get() = ready && page == UtilityPage.Dock && !dragging && !freeMotion

    /** Opens [next] from wherever the capsule is; a settings page closes straight back. */
    fun openPage(next: UtilityPage) {
        // Input stays owned while closing to Dock. Don't interrupt that handoff
        // or restart a menu that's already open. Dock entry uses reveal().
        if (next == UtilityPage.Menu) {
            if (page != UtilityPage.Dock && page != UtilityPage.Menu) reveal()
            return
        }
        if (next == UtilityPage.Keyboard) keyboardForText = false
        changePage(next)
        if (page == next && next.isSettings) closesToPad = true
    }

    fun reveal() { changePage(UtilityPage.Menu) }
    fun showGameOptions() { changePage(UtilityPage.Gaming) }
    fun dismiss(): Boolean {
        if (page == UtilityPage.Dock) return false
        pendingAction = null
        val target = if (page == UtilityPage.Keyboard && keyboardForText || closesToPad) UtilityPage.Dock
            else if (page == UtilityPage.Keyboard || page.isSettings) UtilityPage.Menu else UtilityPage.Dock
        if (page == UtilityPage.Keyboard && target == UtilityPage.Dock) textKeyboardTucked = false
        requestPage(target)
        return true
    }
    /** A guest text field wants a keyboard and Portal's stands in for Android's. */
    fun showTextKeyboard(): Boolean {
        if (page == UtilityPage.Keyboard) return true
        if (page != UtilityPage.Dock || !ready || dragging || freeMotion) return false
        if (!SessionControls.acquireUtility(inputOwner, keyboard = true)) return false
        pendingAction = null
        keyboardForText = true
        keyboardMinimized = textKeyboardTucked
        requestPage(UtilityPage.Keyboard)
        composition.clearFocus()
        return true
    }
    /** That field lost focus, or a hardware keyboard took over. */
    fun closeTextKeyboard() {
        if (page != UtilityPage.Keyboard || !keyboardForText) return
        pendingAction = null
        requestPage(UtilityPage.Dock)
    }
    fun openVeil() { handoff { onOpen(null) } }
    private fun handoff(action: () -> Unit) {
        pendingAction = action
        requestPage(UtilityPage.Dock)
    }
    private fun releaseInput() {
        val released = SessionControls.releaseUtility(inputOwner)
        composition.clearFocus()
        if (released || !SessionControls.isUtilityVisible()) updateFrameRate(false)
    }
    private fun ownsPointerAt(x: Float, y: Float): Boolean = when (page) {
        UtilityPage.Keyboard -> keyboardBounds.contains(x, y)
        UtilityPage.Dock -> !dockHidden && hubBounds.contains(x, y)
        else -> true
    }

    override fun onResolvePointerIcon(event: MotionEvent, pointerIndex: Int): PointerIcon? {
        if (!event.isFromSource(InputDevice.SOURCE_MOUSE)) return super.onResolvePointerIcon(event, pointerIndex)
        // This Compose host fills the screen. Let the desktop surface resolve
        // the icon wherever the controls let pointer input through.
        if (!ownsPointerAt(event.getX(pointerIndex), event.getY(pointerIndex))) return null
        return super.onResolvePointerIcon(event, pointerIndex)
            ?: PointerIcon.getSystemIcon(context, PointerIcon.TYPE_ARROW)
    }

    private fun clearHover(sourceEvent: MotionEvent) {
        if (!hoverOwned) return
        hoverOwned = false
        val exit = MotionEvent.obtain(sourceEvent)
        exit.action = MotionEvent.ACTION_HOVER_EXIT
        try {
            super.dispatchGenericMotionEvent(exit)
        } finally {
            exit.recycle()
        }
    }

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean {
        val action = event.actionMasked
        if (action == MotionEvent.ACTION_HOVER_ENTER || action == MotionEvent.ACTION_HOVER_MOVE || action == MotionEvent.ACTION_HOVER_EXIT) {
            val inside = ownsPointerAt(event.x, event.y)
            if (!inside || action == MotionEvent.ACTION_HOVER_EXIT) {
                clearHover(event)
                return false
            }
            hoverOwned = true
            return super.dispatchGenericMotionEvent(event)
        }
        if (!ownsPointerAt(event.x, event.y)) return false
        return super.dispatchGenericMotionEvent(event)
    }
    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        if (event.actionMasked == MotionEvent.ACTION_DOWN) {
            touchOwned = ownsPointerAt(event.x, event.y)
            if (!touchOwned) {
                clearHover(event)
                if (composition.hasFocus()) composition.clearFocus()
                return false
            }
        }
        if (!touchOwned) return false
        val result = super.dispatchTouchEvent(event)
        if (event.actionMasked == MotionEvent.ACTION_UP || event.actionMasked == MotionEvent.ACTION_CANCEL) { touchOwned = false; finishHeldSettle() }
        return result || SessionControls.isUtilityVisible()
    }
    override fun onInterceptTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                down = Offset(event.x,event.y); chord = false
                dragEligible = page == UtilityPage.Dock && !dockHidden && !SessionControls.isUtilityVisible() && hubBounds.contains(event.x,event.y)
                dragStart = Offset(hubBounds.centerX(),hubBounds.centerY())
                // Hold a settle under the press so a tap lands on a still hub. Release finishes it.
                if (dragEligible && settle?.isActive == true) { settle?.cancel(); settleHeld = true }
                recycleTracker()
                if (dragEligible) tracker = VelocityTracker.obtain().also { it.addMovement(event) }
            }
            MotionEvent.ACTION_POINTER_DOWN -> { chord = true; return dragEligible }
            MotionEvent.ACTION_MOVE -> {
                tracker?.addMovement(event)
                val delta = Offset(event.x,event.y)-down
                if (dragEligible && !chord && delta.getDistance() > slop) {
                    settleHeld = false
                    dragPoint = clampDragPoint(dragStart + delta)
                    freeMotion = true; dragging = true; page = UtilityPage.Dock; pendingAction = null
                    parent?.requestDisallowInterceptTouchEvent(true)
                    return true
                }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> if (!dragging) recycleTracker()
        }
        return dragging || chord && dragEligible
    }
    private fun clampDragPoint(raw: Offset): Offset {
        val margin = 24 * density
        val minX = area.left + margin
        val maxX = (area.right - margin).coerceAtLeast(minX)
        val minY = area.top + margin
        val maxY = (area.bottom - margin).coerceAtLeast(minY)
        return Offset(raw.x.coerceIn(minX, maxX), raw.y.coerceIn(minY, maxY))
    }
    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        tracker?.addMovement(event)
        when (event.actionMasked) {
            MotionEvent.ACTION_MOVE -> if (dragging && !chord) {
                dragPoint = clampDragPoint(Offset(dragStart.x + event.x - down.x, dragStart.y + event.y - down.y))
            }
            MotionEvent.ACTION_POINTER_DOWN -> chord = true
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                if (dragging) {
                    tracker?.computeCurrentVelocity(1000)
                    val velocity = if (chord || event.actionMasked == MotionEvent.ACTION_CANCEL) Offset.Zero
                        else Offset(tracker?.xVelocity ?: 0f, tracker?.yVelocity ?: 0f)
                    val current = if (event.actionMasked == MotionEvent.ACTION_CANCEL || chord) dragStart else dragPoint
                    val (target, right) = UtilityMenuGeometry.released(area,
                        UtilityMenuGeometry.Point(current.x,current.y), UtilityMenuGeometry.Point(velocity.x,velocity.y),density,resources.configuration.fontScale)
                    dockRight = right
                    settle?.cancel()
                    settleTarget = Offset(target.x,target.y); settleSaves = true
                    settle = scope.launch {
                        anchor.snapTo(current); dragging = false
                        anchor.animateTo(Offset(target.x,target.y), spring(dampingRatio = 0.86f, stiffness = 210f),
                            initialVelocity = velocity.let { Offset(it.x.coerceIn(-2400*density,2400*density),it.y.coerceIn(-2000*density,2000*density)) })
                        freeMotion = false
                        onPositionChanged(if (dockRight) 1f else 0f, anchor.value.y/height.coerceAtLeast(1))
                    }
                }
                parent?.requestDisallowInterceptTouchEvent(false)
                recycleTracker(); chord = false
            }
        }
        return true
    }
    private fun finishHeldSettle() {
        if (!settleHeld) return
        settleHeld = false
        if (page != UtilityPage.Dock) return
        settle = scope.launch {
            anchor.animateTo(settleTarget, spring(dampingRatio = 0.86f, stiffness = 210f))
            if (settleSaves) {
                freeMotion = false
                onPositionChanged(if (dockRight) 1f else 0f, anchor.value.y/height.coerceAtLeast(1))
            }
        }
    }
    private fun recycleTracker() { tracker?.recycle(); tracker = null }
    override fun onWindowFocusChanged(hasWindowFocus: Boolean) {
        super.onWindowFocusChanged(hasWindowFocus)
        if (!hasWindowFocus) {
            hoverOwned = false
            SessionControls.resetDesktopKeyboard()
        }
    }
    /** Gives the refresh rate back once the controls have stayed still for [REFRESH_HOLD_MS]. */
    private val refreshRelease = Runnable { applyFrameRate(false) }
    private fun updateFrameRate(active: Boolean) {
        removeCallbacks(refreshRelease)
        // Held a moment past the motion: the tweens that outlast its springs
        // finish at the full rate, and the window relayout and refresh switch
        // that releasing it causes land on still frames, not the last moving ones.
        if (active || !isAttachedToWindow) applyFrameRate(active)
        else if (highRefresh != false) postDelayed(refreshRelease, REFRESH_HOLD_MS)
    }
    private fun applyFrameRate(active: Boolean) {
        if (highRefresh == active) return
        highRefresh = active
        (context as? PortalActivity)?.setUtilityHighRefresh(active)
        if (android.os.Build.VERSION.SDK_INT >= 35) post {
            val rate = if (active) ((context as? PortalActivity)?.highRefreshTargetMillihz() ?: 0)/1000f else View.REQUESTED_FRAME_RATE_CATEGORY_NO_PREFERENCE
            ComposeOverlay.requestFrameRate(this,if (active && rate <= 0f) View.REQUESTED_FRAME_RATE_CATEGORY_HIGH else rate)
        }
    }
    override fun onDetachedFromWindow() {
        removeCallbacks(refreshRelease)
        settle?.cancel(); settle = null; settleHeld = false
        recycleTracker(); scope.cancel()
        pendingAction = null
        requestPage(UtilityPage.Dock)
        // Gone before a page closed back into its button: the button shows again.
        TouchControls.padStandIn.value = null
        ready = false; dragging = false; freeMotion = false; touchOwned = false; hoverOwned = false
        dragEligible = false; chord = false
        hubBounds.setEmpty(); keyboardBounds.setEmpty(); updateGestureExclusion()
        releaseInput()
        applyFrameRate(false)
        super.onDetachedFromWindow()
    }

    private companion object {
        const val REFRESH_HOLD_MS = 600L
    }
}
