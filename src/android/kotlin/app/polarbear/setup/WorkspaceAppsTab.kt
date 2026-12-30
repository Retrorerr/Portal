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
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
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
import app.polarbear.SettingsDivider
import app.polarbear.Workspaces
import app.polarbear.Workspaces.findActivity
import app.polarbear.setup.components.CategoryLabel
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
    var more by remember { mutableStateOf(activeDistro != Workspaces.DISTRO_OMARCHY && states.values.any { it.busy }) }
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
                SetupBackButton(palette) { more = false }
                Spacer(Modifier.height(6.dp))
                AppsCatalogBody(catalog, states, icons, activeDistro, palette, Modifier.weight(1f, fill = false).fillMaxWidth())
            }
        } else {
            // Omarchy's own menu installs everything else.
            val steam = catalog.firstOrNull { it.id == "steam" }.takeIf { activeDistro == Workspaces.DISTRO_OMARCHY }
            InstalledApps(LinuxApps.catalog.apps, palette) {
                if (steam != null) {
                    val state = states[steam.id]
                    val title = if (state?.installed == true || state?.busy == true) steam.name else "Set up ${steam.name}"
                    ManagedApp(steam, state, icons[steam.id], title, palette)
                } else {
                    CardAction("Get more apps", "Steam and other picks to install.", "Browse", primary = false, palette) { more = true }
                }
            }
        }
    }
}

@Composable
private fun InstalledApps(apps: List<LinuxApps.App>, palette: PortalPalette, more: @Composable () -> Unit) {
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
        item(key = "general", contentType = "general") {
            AppsCard(links, browser, palette, more) { context.findActivity()?.let(OpenWithLinux::askToBeBrowser) }
        }
        item(key = "heading", contentType = "category") {
            Column(Modifier.padding(bottom = 4.dp)) {
                CategoryLabel("Your apps", palette, Modifier.padding(top = 4.dp))
                CardNote(
                    if (apps.isEmpty()) "They show up here once the desktop has started."
                    else "Tap one to open it. Added to your home screen, it opens on its own.",
                    palette, Modifier.padding(horizontal = 14.dp),
                )
            }
        }
        if (refused) item(key = "refused", contentType = "note") {
            CardNote("Your home screen app does not take icons from other apps.", palette, Modifier.padding(horizontal = 14.dp, vertical = 4.dp), palette.accentText)
        }
        items(apps, key = { it.id }, contentType = { "app" }) { app ->
            AppRow(
                app, app.shortcut in LinuxApps.pinned, palette,
                onAdd = { LinuxApps.pin(context, app) { asked -> refused = !asked } },
                onOpen = { AppWindows.openFromPortal(context, app) },
            )
        }
    }
}

/** What there is to do about apps in general: more of them, and Android's web links. */
@Composable
private fun AppsCard(links: LinuxApps.App?, browser: Boolean, palette: PortalPalette, more: @Composable () -> Unit, onLinks: () -> Unit) {
    SettingsCard(palette) {
        more()
        if (links == null) return@SettingsCard
        Spacer(Modifier.height(10.dp))
        SettingsDivider(palette)
        Spacer(Modifier.height(10.dp))
        CardAction(
            if (browser) "Web links open in ${links.name}" else "Open web links in ${links.name}",
            if (browser) "Portal is Android’s browser app." else "Makes Portal Android’s browser app.",
            if (browser) "Change" else "Turn on", primary = !browser, palette, onLinks,
        )
    }
}

@Composable
private fun CardAction(title: String, note: String, button: String, primary: Boolean, palette: PortalPalette, onClick: () -> Unit) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            CardTitle(title, palette)
            CardNote(note, palette)
        }
        PanelButton(button, primary = primary, palette = palette, onClick = onClick)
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
            .padding(horizontal = 14.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(30.dp), contentAlignment = Alignment.Center) {
            icon?.let { Image(it, null, Modifier.size(30.dp), contentScale = ContentScale.Fit) }
                ?: PortalIcon(PortalGlyph.Apps, palette.textMuted)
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
