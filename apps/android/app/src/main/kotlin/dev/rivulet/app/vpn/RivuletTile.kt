package dev.rivulet.app.vpn

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.app.ForegroundServiceStartNotAllowedException
import android.app.StatusBarManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.drawable.Icon
import android.net.VpnService
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import androidx.compose.runtime.snapshotFlow
import dev.rivulet.app.MainActivity
import dev.rivulet.app.R
import dev.rivulet.app.RivuletApplication
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

/** The quick-settings switch: shows whether the VPN runs and starts or stops it. */
class RivuletTile : TileService() {
    private val side get() = (application as RivuletApplication).side
    private var watching: Job? = null

    override fun onTileAdded() {
        side.settings.tileAdded = true
    }

    override fun onTileRemoved() {
        side.settings.tileAdded = false
    }

    override fun onStartListening() {
        // One that was there before this was kept.
        side.settings.tileAdded = true
        watching = CoroutineScope(Dispatchers.Main.immediate).launch {
            snapshotFlow { side.runtime.phase to dev.rivulet.app.Language.locale }.collect { show(it.first) }
        }
    }

    override fun onStopListening() {
        watching?.cancel()
        watching = null
    }

    override fun onClick() {
        when (side.runtime.phase) {
            is VpnState.Phase.Running, VpnState.Phase.Starting -> side.vpn.stop()
            else -> {
                // The first start needs the system's VPN consent, which only the app can ask for.
                if (VpnService.prepare(this) != null) return openApp()
                try {
                    side.vpn.start()
                } catch (_: ForegroundServiceStartNotAllowedException) {
                    openApp()
                }
            }
        }
    }

    companion object {
        /** Whether the system can be asked to add it: from Android 13. */
        val canAsk: Boolean get() = Build.VERSION.SDK_INT >= 33

        /** Has the system ask whether to add it to the quick settings, for a page. */
        fun ask(context: Context, link: VpnLink) {
            if (Build.VERSION.SDK_INT < 33) return
            context.getSystemService(StatusBarManager::class.java).requestAddTileService(
                ComponentName(context, RivuletTile::class.java), "Rivulet", Icon.createWithResource(context, R.drawable.ic_stat_rivulet), context.mainExecutor,
            ) { if (it == StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ADDED || it == StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ALREADY_ADDED) link.set(VpnSettings.TILE_ADDED, true) }
        }
    }

    private fun openApp() {
        val intent = Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK).putExtra(MainActivity.EXTRA_START, true)
        if (Build.VERSION.SDK_INT >= 34) {
            startActivityAndCollapse(android.app.PendingIntent.getActivity(this, 2, intent, android.app.PendingIntent.FLAG_IMMUTABLE))
        } else {
            // Android 12 and 13 take the intent itself.
            @Suppress("DEPRECATION", "StartActivityAndCollapseDeprecated")
            startActivityAndCollapse(intent)
        }
    }

    private fun show(phase: VpnState.Phase) {
        val tile = qsTile ?: return
        tile.icon = Icon.createWithResource(this, R.drawable.ic_stat_rivulet)
        tile.label = "Rivulet"
        when (phase) {
            is VpnState.Phase.Running -> {
                tile.state = Tile.STATE_ACTIVE
                tile.subtitle = tr(S.running)
            }
            VpnState.Phase.Stopping -> {
                tile.state = Tile.STATE_UNAVAILABLE
                tile.subtitle = tr(S.stopping)
            }
            VpnState.Phase.Starting -> {
                tile.state = Tile.STATE_ACTIVE
                tile.subtitle = tr(S.starting)
            }
            is VpnState.Phase.Failed -> {
                tile.state = Tile.STATE_INACTIVE
                tile.subtitle = tr(S.error)
            }
            VpnState.Phase.Stopped -> {
                tile.state = Tile.STATE_INACTIVE
                tile.subtitle = tr(S.stopped)
            }
        }
        tile.updateTile()
    }
}
