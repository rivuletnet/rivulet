package dev.rivulet.app

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.core.content.IntentCompat
import androidx.lifecycle.lifecycleScope
import dev.rivulet.app.system.AndroidTaildropFiles
import dev.rivulet.app.ui.RivuletTheme
import dev.rivulet.app.ui.ShareScreen
import dev.rivulet.control.TailscalePeer
import kotlinx.coroutines.launch

/**
 * "用 Rivulet 发给…" in the share sheet: files from any app, sent over Taildrop to a device
 * picked here. The files are opened before this activity finishes, as the grant to read them
 * ends with it; the progress shows on the Tailscale page.
 */
class ShareActivity : ComponentActivity() {
    private val app get() = application as RivuletApplication

    override fun attachBaseContext(newBase: android.content.Context) {
        super.attachBaseContext(newBase)
        Language.attach(this)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val uris = shared(intent)
        setContent {
            RivuletTheme(app.settings.wash) {
                ShareScreen(app.store, uris.size, onCancel = ::finish, openApp = ::openApp) { peer, tag -> send(uris, peer, tag) }
            }
        }
    }

    private fun shared(intent: Intent): List<Uri> = when (intent.action) {
        Intent.ACTION_SEND -> listOfNotNull(IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java))
        Intent.ACTION_SEND_MULTIPLE -> IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
        else -> emptyList()
    }

    private fun send(uris: List<Uri>, peer: TailscalePeer, tag: String) {
        lifecycleScope.launch {
            val opened = AndroidTaildropFiles.open(this@ShareActivity, uris)
            val sources = opened.sources
            if (sources.isEmpty()) {
                Toast.makeText(this@ShareActivity, opened.error ?: tr(S.no_files_to_send), Toast.LENGTH_LONG).show()
            } else {
                app.store.taildrop.send(sources, peer, tag)
                Toast.makeText(this@ShareActivity, tr(S.sending_to, AndroidTaildropFiles.describe(sources), peer.hostname.ifEmpty { peer.name }), Toast.LENGTH_SHORT).show()
            }
            finish()
        }
    }

    private fun openApp() {
        startActivity(Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        finish()
    }
}
