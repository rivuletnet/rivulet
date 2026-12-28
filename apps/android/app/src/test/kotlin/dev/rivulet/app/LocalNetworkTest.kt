package dev.rivulet.app

import android.app.Application
import android.app.NotificationManager
import android.content.Intent
import android.provider.Settings
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.HomeNotice
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.model.AppSettings
import dev.rivulet.app.system.AttentionNotifier
import dev.rivulet.app.system.LocalNetwork
import dev.rivulet.app.system.LocalNetworkWatch
import dev.rivulet.app.ui.NoticesHarness
import dev.rivulet.app.ui.RivuletTheme
import dev.rivulet.app.vpn.VpnSettings
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowLooper

/** Android 17's local network permission: asked for once, told when a connection needed it. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36])
class LocalNetworkTest {
    @get:Rule
    val compose = createComposeRule()

    private val app = ApplicationProvider.getApplicationContext<TestApplication>()
    private val manager = app.getSystemService(NotificationManager::class.java)
    private val settings = AppSettings(app)
    private val notifier = AttentionNotifier(app)
    private val watch = LocalNetworkWatch(app, VpnSettings(app), notifier, demanded = true)
    private val access = LocalNetwork(app, settings, watch::blocked, watch::recheck, demanded = true)

    private val told get() = manager.activeNotifications.singleOrNull { it.tag == AttentionNotifier.LOCAL_NETWORK_TAG }?.notification

    private fun reach(address: String) {
        watch.reached(address)
        ShadowLooper.idleMainLooper()
    }

    private fun grant() {
        shadowOf(app as Application).grantPermissions(LocalNetwork.PERMISSION)
        access.recheck()
    }

    @Test
    fun itIsAskedForOnce() {
        assertTrue(access.askFirst())
        access.answered(canAskAgain = true)
        assertFalse(access.askFirst())
        assertFalse("the VPN runs without it", access.granted)
        // Before Android 17 there is nothing to ask for.
        assertTrue(LocalNetwork(app, AppSettings(app), { null }, {}, demanded = false).granted)
        val earlier = LocalNetworkWatch(app, VpnSettings(app), notifier, demanded = false)
        earlier.reached("192.168.31.50")
        ShadowLooper.idleMainLooper()
        assertNull(earlier.blocked)
    }

    @Test
    fun aBlockedConnectionIsToldOnceUntilAllowed() {
        assertNull(access.note)
        reach("192.168.31.50")
        assertEquals(Notices.localNetwork("192.168.31.50"), access.note?.copy(sinceMs = null))
        val notification = checkNotNull(told)
        assertEquals(Notices.Channel.Network.id, notification.channelId)
        val allow = shadowOf(notification.actions.single().actionIntent)
        assertTrue(allow.isActivity)
        assertTrue(allow.savedIntent.getBooleanExtra(MainActivity.EXTRA_LOCAL_NETWORK, false))
        // The kernel's list of conclusions says nothing about it.
        notifier.reconcile(emptyList())
        assertNotNull(told)
        // Swiped away, it stays away; the home page keeps the notice, also after the VPN started again.
        manager.cancelAll()
        reach("192.168.31.51")
        watch.stopped()
        assertNull(access.note)
        reach("192.168.31.51")
        assertNull(told)
        assertEquals(Notices.localNetwork("192.168.31.51"), access.note?.copy(sinceMs = null))
        // Allowed in the system's settings: gone at once, and told again if it is taken back.
        grant()
        assertNull(access.note)
        reach("192.168.31.50")
        assertNull(access.note)
        shadowOf(app as Application).denyPermissions(LocalNetwork.PERMISSION)
        reach("192.168.31.50")
        assertNotNull(told)
        grant()
        assertNull(told)
    }

    @Test
    fun allowAsksOrOpensTheSettingsOnceRefusedForGood() {
        reach("192.168.31.50")
        access.allow()
        assertTrue(access.asking)
        access.answered(canAskAgain = true)
        assertFalse(access.asking)
        access.allow()
        assertTrue(access.asking)
        // Interrupted, it can be asked for again.
        access.unanswered()
        assertFalse(access.asking)
        access.allow()
        assertTrue(access.asking)
        access.answered(canAskAgain = false)
        assertNull(shadowOf(app as Application).nextStartedActivity)
        access.allow()
        assertFalse(access.asking)
        val opened: Intent = shadowOf(app as Application).nextStartedActivity
        assertEquals(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, opened.action)
        assertEquals("package:${app.packageName}", opened.dataString)
    }

    @Test
    fun theHomePagesNoticeAllows() {
        reach("192.168.31.50")
        app.store.localNetwork = access
        compose.setContent {
            RivuletTheme(dark = false) {
                NoticesHarness(app.store, HomeNotice.of(emptyList(), null, listOfNotNull(app.store.localNetwork?.note)))
            }
        }
        compose.onNodeWithContentDescription("1 条提醒").performClick()
        compose.onNodeWithText(dev.rivulet.app.logic.Format.keepParts("局域网连不上")).assertExists()
        compose.onNodeWithText("允许").performClick()
        assertTrue(access.asking)
    }
}
