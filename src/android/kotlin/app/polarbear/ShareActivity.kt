package app.polarbear

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.widget.Toast

/**
 * Portal in Android's share sheet: files go to Linux Downloads, a link opens
 * in the Linux browser, other text goes on the clipboard. It only passes the
 * share on, because Portal's own activity must stay the one in its task.
 */
class ShareActivity : Activity() {
    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        val files = files(intent).filter { it.scheme == "content" }.distinct()
        val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString().orEmpty()
        val link = LINK.find(text)?.value
        val portal = Intent(this, PortalActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        when {
            files.isNotEmpty() -> {
                // The clip carries this activity's right to read them over to what copies them.
                val clip = ClipData.newRawUri(null, files.first())
                files.drop(1).forEach { clip.addItem(ClipData.Item(it)) }
                if (SessionService.isActive() && FileTransfers.importShared(null, files)) {
                    // The desktop is running, so there is no need to leave the other app.
                    TransferService.keepReadable(this, clip)
                    Toast.makeText(applicationContext, "Copying to your desktop's Downloads", Toast.LENGTH_SHORT).show()
                } else portal.setAction(ACTION_FILES).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION).let {
                    it.clipData = clip
                    start(it)
                }
            }
            link != null -> start(portal.setAction(ACTION_LINK).putExtra(Intent.EXTRA_TEXT, link))
            text.isNotEmpty() -> {
                getSystemService(ClipboardManager::class.java)?.setPrimaryClip(ClipData.newPlainText("Portal", text))
                start(portal)
                Toast.makeText(applicationContext, "Copied. Paste it in your desktop.", Toast.LENGTH_SHORT).show()
            }
            else -> Toast.makeText(applicationContext, "Portal can take files, links and text.", Toast.LENGTH_SHORT).show()
        }
        finish()
    }

    private fun start(portal: Intent) {
        try {
            startActivity(portal)
        } catch (_: SecurityException) {
            Toast.makeText(applicationContext, "The other app did not let Portal read this.", Toast.LENGTH_SHORT).show()
        }
    }

    @Suppress("DEPRECATION")
    private fun files(intent: Intent): List<Uri> = try {
        when (intent.action) {
            Intent.ACTION_SEND ->
                listOfNotNull(
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
                    else intent.getParcelableExtra<Uri>(Intent.EXTRA_STREAM),
                )
            Intent.ACTION_SEND_MULTIPLE ->
                (if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri::class.java)
                else intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM)).orEmpty().filterNotNull()
            else -> emptyList()
        }
    } catch (_: RuntimeException) {
        // Another app's parcel, which can hold anything.
        emptyList()
    }

    companion object {
        private const val ACTION_FILES = "app.polarbear.SHARED_FILES"
        private const val ACTION_LINK = "app.polarbear.SHARED_LINK"
        private val LINK = Regex("""https?://\S+""")

        /** Portal's activity got an intent. True when it was a share from here. */
        fun receive(host: PortalActivity, intent: Intent): Boolean {
            when (intent.action) {
                ACTION_FILES -> {
                    val clip = intent.clipData ?: return false
                    FileTransfers.importShared(host, (0 until clip.itemCount).mapNotNull { clip.getItemAt(it).uri })
                }
                ACTION_LINK -> DesktopBridge.openLink(intent.getStringExtra(Intent.EXTRA_TEXT) ?: return false)
                else -> return false
            }
            // A recreated activity starts from this intent again.
            intent.action = Intent.ACTION_MAIN
            return true
        }
    }
}
