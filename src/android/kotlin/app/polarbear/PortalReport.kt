package app.polarbear

// Bug and compatibility reports. Portal uploads nothing itself: it fills a
// GitHub issue form with the device summary the person has just seen, and they
// decide whether to post it. The field ids match .github/ISSUE_TEMPLATE, and
// tests/report_privacy.rs holds the two together.

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.MediaCodecList
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.widget.Toast
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread

object PortalReport {
    private const val TAG = "PortalReport"
    private const val NEW_ISSUE = "https://github.com/Retrorerr/Portal/issues/new"
    const val BUG_FORM = "bug-report.yml"
    const val COMPATIBILITY_FORM = "compatibility-report.yml"
    // GitHub answers 414 from about 8 KB; encoding roughly doubles this text.
    private const val MAX_PREFILLED_CHARS = 2500
    private val main = Handler(Looper.getMainLooper())
    private val reportingFailure = AtomicBoolean(false)

    @JvmStatic private external fun nativeSummary(): String?

    @JvmStatic private external fun nativeGraphicsSnapshot()

    /**
     * Keeps Portal's and KWin's graphics flight recorders (the last few seconds of
     * frames) for the diagnostics export. Call before leaving the desktop to report,
     * so what the user just saw is still in them. Returns at once.
     */
    fun graphicsSnapshot() {
        try {
            nativeGraphicsSnapshot()
        } catch (error: UnsatisfiedLinkError) {
            Log.w(TAG, "graphics snapshot unavailable", error)
        }
    }

    /** Everything a report carries about the device. Blocking: off the main thread. */
    fun summary(context: Context): String {
        val native = try {
            nativeSummary().orEmpty()
        } catch (error: UnsatisfiedLinkError) {
            Log.w(TAG, "native summary unavailable", error)
            ""
        }
        return "package=${context.packageName}\n$native${deviceDetails(context)}"
    }

    /** What only Android's Java side knows. Also called from native for the archive. */
    @JvmStatic fun deviceDetails(context: Context): String =
        "${hardwareCodecs()}\n${SessionEnds.records(context)}"

    /** Which video codecs this chip has in hardware. */
    private fun hardwareCodecs(): String {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return "hw_codecs=unknown (before Android 10)"
        return try {
            val decoders = sortedMapOf<String, Pair<Int, Int>>()
            val encoders = sortedMapOf<String, Pair<Int, Int>>()
            for (codec in MediaCodecList(MediaCodecList.ALL_CODECS).codecInfos) {
                if (!codec.isHardwareAccelerated || codec.name.endsWith(".secure")) continue
                for (type in codec.supportedTypes) {
                    if (!type.startsWith("video/")) continue
                    val video = codec.getCapabilitiesForType(type).videoCapabilities ?: continue
                    val w = video.supportedWidths.upper
                    val h = video.supportedHeights.upper
                    val key = type.substringAfterLast('/').substringAfterLast('.')
                    val target = if (codec.isEncoder) encoders else decoders
                    val prev = target[key]
                    if (prev == null || w.toLong() * h > prev.first.toLong() * prev.second) {
                        target[key] = w to h
                    }
                }
            }
            fun line(codecs: Map<String, Pair<Int, Int>>) =
                codecs.entries.joinToString { "${it.key} ${it.value.first}x${it.value.second}" }.ifEmpty { "none" }
            "hw_decoders=${line(decoders)}\nhw_encoders=${line(encoders)}"
        } catch (error: RuntimeException) {
            "hw_codecs=unavailable (${error.javaClass.simpleName})"
        }
    }

    /** Open the form in a browser, filled in. False if nothing can open it. */
    fun openForm(context: Context, form: String, summary: String, evidence: String? = null): Boolean {
        val uri = Uri.parse(NEW_ISSUE).buildUpon()
            .appendQueryParameter("template", form)
            .appendQueryParameter("device-info", summary.take(MAX_PREFILLED_CHARS))
        if (form == COMPATIBILITY_FORM) {
            uri.appendQueryParameter("title", "[Compatibility]: ${Build.MANUFACTURER} ${Build.MODEL}")
        }
        if (!evidence.isNullOrBlank()) {
            uri.appendQueryParameter("evidence", "Portal showed:\n${evidence.take(MAX_PREFILLED_CHARS / 2)}")
        }
        val view = Intent(Intent.ACTION_VIEW, uri.build()).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        // The GitHub app claims these links and drops the filled-in fields, so
        // ask for whatever handles any web page: the person's browser.
        val browser = Intent(view).apply {
            selector = Intent(Intent.ACTION_VIEW, Uri.parse("https://example.com")).addCategory(Intent.CATEGORY_BROWSABLE)
        }
        val android = androidBrowser(context)?.let { Intent(view).setPackage(it) }
        for (intent in listOfNotNull(android, browser, view)) {
            try {
                context.startActivity(intent)
                return true
            } catch (error: RuntimeException) {
                Log.w(TAG, "could not open the report form", error)
            }
        }
        return false
    }

    /**
     * Another browser when Portal is the default one: the form is for a desktop
     * that may not work, so it does not open in there.
     */
    private fun androidBrowser(context: Context): String? {
        val page = Intent(Intent.ACTION_VIEW, Uri.parse("https://example.com")).addCategory(Intent.CATEGORY_BROWSABLE)
        val packages = context.packageManager
        fun own(name: String) = name == "app.polarbear" || name.startsWith("app.polarbear.")
        val default = packages.resolveActivity(page, PackageManager.MATCH_DEFAULT_ONLY)?.activityInfo?.packageName
        if (default == null || !own(default)) return null
        return packages.queryIntentActivities(page, PackageManager.MATCH_ALL)
            .firstOrNull { it.activityInfo.exported && !own(it.activityInfo.packageName) }?.activityInfo?.packageName
    }

    /** For the screens shown when things went wrong: straight to a filled bug form. Main thread. */
    fun reportFailure(context: Context, reason: String?) {
        if (!reportingFailure.compareAndSet(false, true)) return
        val app = context.applicationContext
        thread(name = "portal-report") {
            val summary = try {
                summary(app)
            } finally {
                reportingFailure.set(false)
            }
            main.post {
                if (!openForm(app, BUG_FORM, summary, reason)) {
                    copy(app, summary)
                    Toast.makeText(app, "No browser found. Device details copied.", Toast.LENGTH_LONG).show()
                }
            }
        }
    }

    fun copy(context: Context, text: String) {
        val clipboard = context.getSystemService(ClipboardManager::class.java) ?: return
        clipboard.setPrimaryClip(ClipData.newPlainText("Portal device details", text))
    }
}
