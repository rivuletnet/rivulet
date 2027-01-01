package dev.rivulet.app

import android.app.NotificationManager
import android.os.Build
import android.os.Looper
import android.service.quicksettings.Tile
import androidx.compose.runtime.snapshots.Snapshot
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Notices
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
import org.robolectric.util.ReflectionHelpers

@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36])
class LegacyLanguageTest {
    /** Exercise the pre-LocaleManager branches in the standard Robolectric sandbox. */
    @Test
    fun localChoiceIsReadByTheVpnAndQuickSettings() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        val manager = app.getSystemService(NotificationManager::class.java)
        RivuletVpnService.createChannel(app)
        val tile = Robolectric.buildService(RivuletTile::class.java).create().get()
        val original = Build.VERSION.SDK_INT
        try {
            ReflectionHelpers.setStaticField(Build.VERSION::class.java, "SDK_INT", Build.VERSION_CODES.S)
            assertFalse(RivuletTile.canAsk)
            tile.onStartListening()
            fun checkTile(expected: String, state: Int) {
                Snapshot.sendApplyNotifications()
                shadowOf(Looper.getMainLooper()).idle()
                assertEquals(state, tile.qsTile.state)
                assertEquals(expected, tile.qsTile.subtitle.toString())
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
            assertEquals("VPN отключён", Notices.revoked.title)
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
            checkTile("Running", Tile.STATE_ACTIVE)
            app.side.runtime.phase = VpnState.Phase.Stopping
            checkTile("Stopping", Tile.STATE_UNAVAILABLE)
            app.side.runtime.phase = VpnState.Phase.Failed("sample")
            checkTile("Error", Tile.STATE_INACTIVE)
            Language.select(app, "system")
            assertEquals("system", file.readText())
            checkTile("出错", Tile.STATE_INACTIVE)
        } finally {
            ReflectionHelpers.setStaticField(Build.VERSION::class.java, "SDK_INT", original)
            tile.onStopListening()
        }
    }
}
