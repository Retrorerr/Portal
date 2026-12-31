package app.polarbear

import android.content.ActivityNotFoundException
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.appcompat.app.AppCompatActivity
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.calculateStartPadding
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.graphics.drawable.toBitmap
import app.polarbear.setup.BeginInstallButton
import app.polarbear.setup.LocalPortalPalette
import app.polarbear.setup.PortalDimens
import app.polarbear.setup.PortalMark
import app.polarbear.setup.PortalPalette
import app.polarbear.setup.PortalTheme
import app.polarbear.setup.SetupLinkButton
import app.polarbear.setup.components.PortalUiDensity
import java.text.Collator
import kotlin.concurrent.thread

/**
 * What Android's Home button opens while Portal is the Home app: the desktop,
 * or the Android apps when the desktop was in front already.
 *
 * It stays below everything else, in a process of its own. So when the desktop
 * closes, for whatever reason, this is what is left on the screen. It only opens
 * the desktop for the Home button or a button here, never because it came to
 * the screen, or a desktop that can't start would come back without end.
 */
class HomeActivity : AppCompatActivity() {
    /** The desktop is on its way, so there is nothing to show here. */
    private var opening by mutableStateOf(false)
    private var apps by mutableStateOf<List<AndroidApp>>(emptyList())
    /** The Android apps are in front, after a press of Home. */
    private var showsApps = false
    private var pressedAt = -SAME_PRESS_MS
    private val main = Handler(Looper.getMainLooper())
    private val stopWaiting = Runnable { opening = false }

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() = Unit // There is nothing behind Home.
        })
        setContentView(ComposeView(this).apply {
            setContent {
                PortalTheme {
                    PortalUiDensity {
                        val palette = LocalPortalPalette.current
                        Box(Modifier.fillMaxSize().background(palette.background)) {
                            if (!opening) HomeScreen(apps, palette, ::openDesktop, ::openApp, ::openAppInfo) { HomeApp.choose(this@HomeActivity) }
                        }
                    }
                }
            }
        })
        // With a state, Android only brings back what was here before.
        if (state == null) homePressed()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        homePressed()
    }

    private fun homePressed() {
        val now = SystemClock.elapsedRealtime()
        // A swipe sends its intent twice at times.
        if (now - pressedAt < SAME_PRESS_MS) return
        pressedAt = now
        if (showsApps || !HomeApp.desktopWasInFront(this)) return openDesktop()
        showsApps = true
        opening = false
    }

    override fun onStart() {
        super.onStart()
        readApps()
    }

    override fun onStop() {
        super.onStop()
        showsApps = false
        main.removeCallbacks(stopWaiting)
        opening = false
    }

    /** As Portal's icon does. */
    private fun openDesktop() {
        showsApps = false
        opening = true
        main.removeCallbacks(stopWaiting)
        main.postDelayed(stopWaiting, OPENING_MS)
        startActivity(
            Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
                .setClass(this, PortalActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED),
        )
    }

    private fun openApp(app: AndroidApp) = start(
        Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER).setComponent(app.component)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED),
        app,
    )

    private fun openAppInfo(app: AndroidApp) = start(
        Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", app.component.packageName, null))
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        app,
    )

    private fun start(intent: Intent, app: AndroidApp) {
        try {
            startActivity(intent)
        } catch (error: ActivityNotFoundException) {
            couldNotOpen(app, error)
        } catch (error: SecurityException) {
            couldNotOpen(app, error)
        }
    }

    private fun couldNotOpen(app: AndroidApp, error: RuntimeException) {
        Log.w(TAG, "could not open ${app.component}", error)
        Toast.makeText(this, "${app.name} could not be opened.", Toast.LENGTH_SHORT).show()
        readApps()
    }

    private fun readApps() {
        val before = apps
        thread(name = "android-apps", isDaemon = true) {
            val now = AndroidApp.all(applicationContext, before)
            main.post { apps = now }
        }
    }

    private companion object {
        const val TAG = "HomeActivity"
        const val OPENING_MS = 3_000L
        const val SAME_PRESS_MS = 400L
    }
}

/** An app of Android's, as its launcher lists it. */
internal class AndroidApp(val component: ComponentName, val name: String, private val updated: Long, val icon: ImageBitmap) {
    companion object {
        private const val ICON_PX = 168

        /** Every app but Portal. The icons of [known] ones are kept. */
        fun all(context: Context, known: List<AndroidApp>): List<AndroidApp> {
            val packages = context.packageManager
            val icons = known.associateBy { it.component }
            val names = Collator.getInstance()
            return packages.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER), 0)
                .filter { it.activityInfo.packageName != context.packageName }
                .mapNotNull { found ->
                    val component = ComponentName(found.activityInfo.packageName, found.activityInfo.name)
                    runCatching {
                        val updated = packages.getPackageInfo(component.packageName, 0).lastUpdateTime
                        val name = found.loadLabel(packages).toString()
                        val icon = icons[component]?.takeIf { it.updated == updated }?.icon
                            ?: found.loadIcon(packages).toBitmap(ICON_PX, ICON_PX).asImageBitmap()
                        AndroidApp(component, name, updated, icon)
                    }.onFailure { Log.w("HomeActivity", "left out $component", it) }.getOrNull()
                }
                .distinctBy { it.component }
                .sortedWith { a, b -> names.compare(a.name, b.name) }
        }
    }
}

@Composable
private fun HomeScreen(
    apps: List<AndroidApp>,
    palette: PortalPalette,
    onDesktop: () -> Unit,
    onApp: (AndroidApp) -> Unit,
    onAppInfo: (AndroidApp) -> Unit,
    onChange: () -> Unit,
) {
    val insets = WindowInsets.systemBars.union(WindowInsets.displayCutout).asPaddingValues()
    val direction = LocalLayoutDirection.current
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
        LazyVerticalGrid(
            columns = GridCells.Adaptive(96.dp),
            modifier = Modifier.widthIn(max = 1040.dp).fillMaxSize(),
            contentPadding = PaddingValues(
                start = insets.calculateStartPadding(direction) + 20.dp,
                top = insets.calculateTopPadding() + 32.dp,
                end = insets.calculateEndPadding(direction) + 20.dp,
                bottom = insets.calculateBottomPadding() + 24.dp,
            ),
        ) {
            item(key = "top", span = { GridItemSpan(maxLineSpan) }) {
                Column(Modifier.fillMaxWidth().padding(bottom = 28.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                    PortalMark(palette, 56.dp)
                    Spacer(Modifier.height(24.dp))
                    // Its glow spills past the button, and takes no room of its own.
                    BeginInstallButton(
                        palette, centered = true, onBeginInstall = onDesktop, label = "Open desktop",
                        modifier = Modifier.height(PortalDimens.BeginHeight),
                    )
                    Spacer(Modifier.height(12.dp))
                    SetupLinkButton("Change Home app", palette, onChange)
                }
            }
            items(apps, key = { it.component.flattenToString() }) { app ->
                AndroidAppTile(app, palette, { onApp(app) }, { onAppInfo(app) })
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun AndroidAppTile(app: AndroidApp, palette: PortalPalette, onOpen: () -> Unit, onInfo: () -> Unit) {
    val tap = remember { MutableInteractionSource() }
    val pressed by tap.collectIsPressedAsState()
    Column(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(18.dp))
            .background(if (pressed) palette.pressedFill else Color.Transparent)
            .combinedClickable(
                interactionSource = tap,
                indication = null,
                role = Role.Button,
                onLongClickLabel = "App info",
                onLongClick = onInfo,
                onClick = onOpen,
            )
            .padding(horizontal = 6.dp, vertical = 12.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Image(app.icon, contentDescription = null, Modifier.size(52.dp))
        Text(
            app.name,
            Modifier.padding(top = 8.dp),
            fontSize = 12.sp,
            lineHeight = 16.sp,
            fontWeight = FontWeight.Medium,
            color = palette.textSecondary,
            textAlign = TextAlign.Center,
            maxLines = 2,
            minLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
