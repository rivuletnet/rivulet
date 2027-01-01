package dev.rivulet.app

import android.app.Notification
import android.app.NotificationManager
import android.os.Looper
import android.service.quicksettings.Tile
import androidx.compose.runtime.snapshots.Snapshot
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.system.AttentionNotifier
import dev.rivulet.app.vpn.RivuletTile
import dev.rivulet.app.vpn.RivuletVpnService
import dev.rivulet.app.vpn.VpnState
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [31])
class LegacyLanguageTest {
    @Test
    fun localChoiceIsReadByTheVpnAndQuickSettings() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        val manager = app.getSystemService(NotificationManager::class.java)
        RivuletVpnService.createChannel(app)
        val tile = Robolectric.buildService(RivuletTile::class.java).create().get()
        assertFalse(RivuletTile.canAsk)
        tile.onStartListening()
        try {
            fun checkTile(expected: String, state: Int) {
                Snapshot.sendApplyNotifications()
                shadowOf(Looper.getMainLooper()).idle()
                assertEquals(state, tile.qsTile.state)
                assertEquals(expected, tile.qsTile.subtitle.toString())
            }
            fun checkNotification(title: String, reconnect: String) {
                app.side.notifier.revoked()
                val posted = manager.activeNotifications.single { it.tag == AttentionNotifier.REVOKED_TAG }.notification
                assertEquals(Notices.Channel.Revoked.id, posted.channelId)
                assertEquals(title, posted.extras.getCharSequence(Notification.EXTRA_TITLE).toString())
                assertEquals(reconnect, posted.actions.single().title.toString())
            }

            Language.select(app, "ru")
            val file = File(app.noBackupFilesDir, "language")
            assertEquals("ru", file.readText())
            val activity = Robolectric.buildActivity(MainActivity::class.java).create()
            try {
                assertEquals("Язык", activity.get().getString(R.string.language))
            } finally {
                activity.destroy()
            }
            checkNotification("VPN отключён", "Переподключиться")
            assertEquals("Состояние VPN", manager.getNotificationChannel(RivuletVpnService.CHANNEL).name.toString())
            checkTile("Остановлено", Tile.STATE_INACTIVE)
            app.side.runtime.phase = VpnState.Phase.Starting
            checkTile("Запуск", Tile.STATE_ACTIVE)
            app.side.runtime.phase = VpnState.Phase.Running("sample", null, 1)
            checkTile("Работает", Tile.STATE_ACTIVE)

            // Another process changed the preference. The VPN rereads it without restarting.
            file.writeText("en")
            app.side.recheck()
            assertEquals("en", Language.choice)
            assertEquals("Nodes and groups", manager.getNotificationChannel(Notices.Channel.Nodes.id).name.toString())
            checkNotification("VPN disconnected", "Reconnect")
            checkTile("Running", Tile.STATE_ACTIVE)
            app.side.runtime.phase = VpnState.Phase.Stopping
            checkTile("Stopping", Tile.STATE_UNAVAILABLE)
            app.side.runtime.phase = VpnState.Phase.Failed("sample")
            checkTile("Error", Tile.STATE_INACTIVE)
            Language.select(app, "system")
            assertEquals("system", file.readText())
            checkTile("出错", Tile.STATE_INACTIVE)
        } finally {
            tile.onStopListening()
        }
    }
}
