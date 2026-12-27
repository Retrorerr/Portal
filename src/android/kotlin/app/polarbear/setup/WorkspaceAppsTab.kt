package app.polarbear.setup

// The Apps tab of Workspace settings: every app of the open workspace, to open
// in a window of its own or to put on the home screen (LinuxApps.kt,
// AppWindows.kt), and the featured ones to install.

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.AppWindows
import app.polarbear.ComposeOverlay
import app.polarbear.LinuxApps
import app.polarbear.OpenWithLinux
import app.polarbear.Workspaces.findActivity
import app.polarbear.setup.components.PortalEmphasizedAccelerate
import app.polarbear.setup.components.PortalEmphasizedDecelerate
import app.polarbear.setup.components.PortalGlyph
import app.polarbear.setup.components.PortalIcon

private val AppRowShape = RoundedCornerShape(14.dp)

@Composable
internal fun WorkspaceAppsTab(
    catalog: List<EssentialApp>,
    states: Map<String, ComposeOverlay.OptionalAppUiState>,
    icons: Map<String, ImageBitmap>,
    activeDistro: String,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
) {
    var more by remember { mutableStateOf(states.values.any { it.busy }) }
    AnimatedContent(
        targetState = more,
        modifier = modifier,
        transitionSpec = {
            fadeIn(tween(240, delayMillis = 40, easing = PortalEmphasizedDecelerate))
                .togetherWith(fadeOut(tween(120, easing = PortalEmphasizedAccelerate)))
                .using(SizeTransform(clip = false))
        },
        label = "apps section",
    ) { featured ->
        if (featured) {
            Column {
                TurnRow("‹  Your apps", palette) { more = false }
                AppsCatalogBody(catalog, states, icons, activeDistro, palette, Modifier.weight(1f, fill = false).fillMaxWidth())
            }
        } else {
            InstalledApps(LinuxApps.catalog.apps, palette) { more = true }
        }
    }
}

/** Between the installed apps and the ones to get. */
@Composable
private fun TurnRow(text: String, palette: PortalPalette, note: String? = null, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val fill = animateFloatAsState(if (pressed) 1f else 0f, tween(110), label = "apps turn press")
    Row(
        Modifier
            .fillMaxWidth()
            .clip(AppRowShape)
            .drawBehind { if (fill.value > 0.001f) drawRect(palette.pressedFill, alpha = fill.value) }
            .clickable(interaction, indication = null, role = Role.Button, onClick = onClick)
            .padding(horizontal = 6.dp, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(text, color = palette.textPrimary, fontSize = 14.sp, fontWeight = FontWeight.Medium)
            if (note != null) Text(note, color = palette.textSecondary, fontSize = 11.sp)
        }
        if (note != null) Text("›", Modifier.padding(horizontal = 8.dp), color = palette.textMuted, fontSize = 18.sp)
    }
}

@Composable
private fun InstalledApps(apps: List<LinuxApps.App>, palette: PortalPalette, onMore: () -> Unit) {
    val context = LocalContext.current
    val focused = LocalWindowInfo.current.isWindowFocused
    // Android's own questions, about an icon or the browser, end with this window in front again.
    var browser by remember { mutableStateOf(OpenWithLinux.isBrowser(context)) }
    LaunchedEffect(focused) {
        browser = OpenWithLinux.isBrowser(context)
        LinuxApps.refreshPinned(context)
    }
    var refused by remember { mutableStateOf(false) }
    val links = LinuxApps.catalog.defaults["x-scheme-handler/https"]?.let(LinuxApps::find)
    val list = rememberLazyListState()
    LazyColumn(state = list, modifier = Modifier.fillMaxWidth().veilLazyScrollRegion(list)) {
        item(key = "note", contentType = "note") {
            Text(
                if (apps.isEmpty()) "Your apps show up here once the desktop has started."
                else "Tap an app to open it on its own, or add it to your home screen.",
                Modifier.padding(start = 4.dp, end = 4.dp, bottom = 8.dp),
                color = palette.textMuted, fontSize = 11.sp, lineHeight = 15.sp, fontWeight = FontWeight.Medium,
            )
        }
        if (refused) item(key = "refused", contentType = "note") {
            Text(
                "Your home screen app does not take icons from other apps.",
                Modifier.padding(horizontal = 4.dp, vertical = 6.dp), color = palette.accentText, fontSize = 11.sp,
            )
        }
        if (links != null) item(key = "links", contentType = "links") {
            LinksRow(links, browser, palette) { context.findActivity()?.let(OpenWithLinux::askToBeBrowser) }
        }
        item(key = "more", contentType = "more") {
            TurnRow("Get more apps", palette, note = "Steam and other picks to install", onClick = onMore)
        }
        items(apps, key = { it.id }, contentType = { "app" }) { app ->
            AppRow(
                app, app.shortcut in LinuxApps.pinned, palette,
                onAdd = { LinuxApps.pin(context, app) { asked -> refused = !asked } },
                onOpen = { AppWindows.open(context, app) },
            )
        }
    }
}

/** Android's web links, for the browser this workspace uses. */
@Composable
private fun LinksRow(app: LinuxApps.App, on: Boolean, palette: PortalPalette, onChange: () -> Unit) {
    Row(
        Modifier
            .padding(bottom = 6.dp)
            .fillMaxWidth()
            .clip(AppRowShape)
            .drawBehind { drawRect(palette.pressedFill) }
            .padding(horizontal = 12.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                if (on) "Web links open in ${app.name}" else "Open web links in ${app.name}",
                color = palette.textPrimary, fontSize = 13.sp, fontWeight = FontWeight.Medium,
            )
            Text(
                if (on) "Portal is Android’s browser app" else "Makes Portal Android’s browser app",
                color = palette.textSecondary, fontSize = 11.sp,
            )
        }
        Spacer(Modifier.width(8.dp))
        AppActionPill(if (on) "Change" else "Turn on", primary = !on, palette = palette, onClick = onChange)
    }
}

@Composable
private fun AppRow(app: LinuxApps.App, pinned: Boolean, palette: PortalPalette, onAdd: () -> Unit, onOpen: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val fill = animateFloatAsState(if (pressed) 1f else 0f, tween(110), label = "app row press")
    val icon by rememberLinuxIcon(app)
    Row(
        Modifier
            .fillMaxWidth()
            .clip(AppRowShape)
            .drawBehind { if (fill.value > 0.001f) drawRect(palette.pressedFill, alpha = fill.value) }
            .clickable(interaction, indication = null, role = Role.Button, onClickLabel = "Open ${app.name}", onClick = onOpen)
            .padding(horizontal = 6.dp, vertical = 7.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(34.dp), contentAlignment = Alignment.Center) {
            icon?.let { Image(it, null, Modifier.size(34.dp), contentScale = ContentScale.Fit) }
                ?: PortalIcon(PortalGlyph.Apps, palette.textMuted, size = 20.dp)
        }
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(app.name, color = palette.textPrimary, fontSize = 14.sp, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (app.about.isNotEmpty()) {
                Text(app.about, color = palette.textSecondary, fontSize = 11.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        Spacer(Modifier.width(8.dp))
        if (pinned) {
            Text("Added", Modifier.padding(horizontal = 14.dp, vertical = 7.dp), color = palette.textMuted, fontSize = 12.sp, fontWeight = FontWeight.SemiBold)
        } else {
            AppActionPill("Add", primary = false, palette = palette, onClick = onAdd)
        }
    }
}

@Composable
private fun rememberLinuxIcon(app: LinuxApps.App): State<ImageBitmap?> {
    val context = LocalContext.current
    val arrived = LinuxApps.iconRevision
    return produceState<ImageBitmap?>(LinuxApps.iconInMemory(context, app)?.asImageBitmap(), app, arrived) {
        if (value == null) LinuxApps.icon(context, app) { icon -> if (icon != null) value = icon.asImageBitmap() }
    }
}
