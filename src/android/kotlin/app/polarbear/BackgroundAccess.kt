package app.polarbear

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import app.polarbear.setup.components.launch
import app.polarbear.setup.components.openAppInfo

/** Android's leave for Portal to go on running while it is out of sight. */
internal object BackgroundAccess {
    /**
     * OxygenOS, ColorOS and realme UI keep a list of their own, which only
     * the app's battery page changes. That page adds the app to Android's
     * list too, so [allowed] still tells whether it was done.
     */
    private val ownList = Build.MANUFACTURER.lowercase() in setOf("oneplus", "oppo", "realme")

    val instruction: String = if (ownList) {
        "In App info, open Battery usage and turn on “Allow background activity”."
    } else {
        "Let Portal use the battery in the background."
    }

    val actionLabel: String = if (ownList) "Open App info" else "Allow"

    fun allowed(context: Context): Boolean =
        context.getSystemService(PowerManager::class.java)?.isIgnoringBatteryOptimizations(context.packageName) ?: true

    fun open(context: Context) {
        if (ownList) return openAppInfo(context)
        val ask = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:${context.packageName}"))
        if (!launch(context, ask) && !launch(context, Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))) {
            openAppInfo(context)
        }
    }
}
