package app.polarbear

import android.app.Activity
import android.content.Intent
import android.os.Bundle

/**
 * The launcher's "Portal menu" shortcut. Android starts a shortcut in a
 * cleared task, and clearing Portal's would restart it, so the shortcut lands
 * in this task of its own and hands over to Portal's, as a notification does.
 */
class PortalMenuShortcut : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        startActivity(
            Intent(this, PortalActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                .putExtra(PortalActivity.EXTRA_OPEN_MENU, true),
        )
        finish()
    }
}
