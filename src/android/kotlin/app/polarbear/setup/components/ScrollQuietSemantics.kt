package app.polarbear.setup.components

import android.view.accessibility.AccessibilityManager
import androidx.compose.foundation.gestures.ScrollableState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.node.CompositionLocalConsumerModifierNode
import androidx.compose.ui.node.ModifierNodeElement
import androidx.compose.ui.node.ObserverModifierNode
import androidx.compose.ui.node.SemanticsModifierNode
import androidx.compose.ui.node.currentValueOf
import androidx.compose.ui.node.invalidateSemantics
import androidx.compose.ui.node.observeReads
import androidx.compose.ui.platform.InspectorInfo
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.SemanticsPropertyReceiver

/*
 * Portal's keyboard service counts as an enabled accessibility service, so
 * Compose maintains the semantics tree for every user. Each scroll frame moves
 * rows, and Compose then rebuilds and geometry-sorts the whole window's tree:
 * every frame from the scroll-position observer, and ten times a second from
 * its change checker. That took more than half of the main thread while a
 * veil list scrolled. While a region scrolls, its window publishes no
 * semantics; the full tree returns when it settles. A screen reader that
 * explores by touch keeps the tree throughout.
 */

/** Counts the scroll regions under a [quietSemanticsHost] that are moving. */
internal class SemanticsQuiet {
    var moving by mutableIntStateOf(0)
}

internal val LocalSemanticsQuiet = staticCompositionLocalOf<SemanticsQuiet?> { null }

/** Clears this subtree's semantics while any region under it scrolls. */
internal fun Modifier.quietSemanticsHost(quiet: SemanticsQuiet): Modifier =
    this then QuietElement(quiet = quiet, state = null)

/** The same quiet as a scroll's, for the whole window while a panel morphs. */
@Composable
internal fun QuietSemanticsWhile(moving: Boolean) {
    val quiet = LocalSemanticsQuiet.current
    if (moving && quiet != null) {
        DisposableEffect(quiet) {
            quiet.moving += 1
            onDispose { quiet.moving = (quiet.moving - 1).coerceAtLeast(0) }
        }
    }
}

/**
 * Marks a scroll region. It reports to the enclosing [LocalSemanticsQuiet]
 * host, and clears its own rows when there is none.
 */
internal fun Modifier.quietSemanticsWhileScrolling(state: ScrollableState): Modifier =
    this then QuietElement(quiet = null, state = state)

private data class QuietElement(
    val quiet: SemanticsQuiet?,
    val state: ScrollableState?,
) : ModifierNodeElement<QuietNode>() {
    override fun create() = QuietNode(quiet, state)
    override fun update(node: QuietNode) = node.update(quiet, state)
    override fun InspectorInfo.inspectableProperties() {
        name = if (state == null) "quietSemanticsHost" else "quietSemanticsWhileScrolling"
    }
}

private class QuietNode(
    private var hostState: SemanticsQuiet?,
    private var scrollState: ScrollableState?,
) : Modifier.Node(),
    SemanticsModifierNode,
    ObserverModifierNode,
    CompositionLocalConsumerModifierNode {

    /** The host this region counted itself into while moving. */
    private var reportedTo: SemanticsQuiet? = null
    private var clearing = false

    override val shouldClearDescendantSemantics: Boolean get() = clearing

    override fun SemanticsPropertyReceiver.applySemantics() = Unit

    fun update(quiet: SemanticsQuiet?, state: ScrollableState?) {
        hostState = quiet
        scrollState = state
        refresh()
    }

    override fun onAttach() = refresh()

    override fun onDetach() {
        report(null)
        clearing = false
    }

    override fun onObservedReadsChanged() = refresh()

    private fun refresh() {
        if (!isAttached) return
        val host = hostState
        val state = scrollState
        var moving = false
        var enclosing: SemanticsQuiet? = null
        observeReads {
            if (host != null) {
                moving = host.moving > 0
            } else if (state != null) {
                moving = state.isScrollInProgress
                enclosing = currentValueOf(LocalSemanticsQuiet)
            }
        }
        val quiet = moving && !touchExploring()
        if (state != null) report(if (quiet) enclosing else null)
        setClearing(quiet && (host != null || enclosing == null))
    }

    private fun report(target: SemanticsQuiet?) {
        if (reportedTo === target) return
        reportedTo?.let { it.moving = (it.moving - 1).coerceAtLeast(0) }
        target?.let { it.moving += 1 }
        reportedTo = target
    }

    private fun setClearing(value: Boolean) {
        if (clearing == value) return
        clearing = value
        invalidateSemantics()
    }

    private fun touchExploring(): Boolean =
        currentValueOf(LocalContext).getSystemService(AccessibilityManager::class.java)
            ?.isTouchExplorationEnabled == true
}
