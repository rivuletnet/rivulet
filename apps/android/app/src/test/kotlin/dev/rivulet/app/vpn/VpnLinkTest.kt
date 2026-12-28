package dev.rivulet.app.vpn

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.ComponentName
import android.content.Context
import android.os.Looper
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.TestApplication
import dev.rivulet.app.logic.AppScope
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.model.KernelController
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.RunState
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.system.NotificationChannels
import java.io.File
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import org.junit.After
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** The pages and the VPN's process over the real binder interface, which here is within one process. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36])
class VpnLinkTest {
    private val app = ApplicationProvider.getApplicationContext<TestApplication>()
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val service = Robolectric.buildService(VpnLinkService::class.java).create().get()
    private val name = ComponentName(app, VpnLinkService::class.java)
    private var ups = 0
    private val link = BoundLink(app, scope) { ups++ }
    private val controller: KernelController = PageController(app, link)

    @After
    fun end() = scope.cancel()

    private fun idle() = shadowOf(Looper.getMainLooper()).idle()

    private fun connect() {
        link.onServiceConnected(name, service.onBind(null))
        idle()
    }

    /** What the home page says, with the kernel's socket closed. */
    private fun shown(): RunState = RunState.of(KernelStore(SampleKernel(), scope), controller)

    @Test
    fun thePagesFollowTheVpn() {
        assertNull(link.state)
        connect()
        assertEquals(VpnState(notificationsOff = setOf(Notices.Channel.TellsWhy.id)), link.state)
        assertEquals(RunState.Stopped(null), shown())
        app.side.runtime.phase = VpnState.Phase.Starting
        app.side.runtime.since = System.currentTimeMillis()
        idle()
        assertTrue(shown() is RunState.Starting)
        val apps = AppScope(AppScope.Mode.Except, listOf("com.example.bank"))
        val up = VpnState.Phase.Running("/run/control.sock", apps, 5)
        app.side.runtime.phase = up
        idle()
        assertEquals(up, link.state?.phase)
        assertEquals(apps, controller.apps)
        app.side.settings.tileAdded = true
        idle()
        assertEquals("connects to the kernel once", 1, ups)
        assertTrue(link.state!!.tileAdded)
        link.set(VpnSettings.START_AT_BOOT, false)
        link.set(VpnSettings.SPEED, false)
        idle()
        assertFalse(VpnSettings(app).startAtBoot || VpnSettings(app).speedInNotification)
        assertEquals(false to false, link.state!!.run { startAtBoot to speedInNotification })
        app.side.runtime.phase = VpnState.Phase.Stopping
        idle()
        assertEquals("a closed socket alone does not release the VPN", RunState.Stopping, shown())
        app.side.runtime.phase = VpnState.Phase.Stopped
        idle()
        assertEquals(RunState.Stopped(null), shown())
        app.side.runtime.phase = VpnState.Phase.Failed("没有启动", "bad config")
        idle()
        assertEquals(RunState.Failed("没有启动", "bad config"), shown())
    }

    /** Not told yet, or its process being started again: neither 已停止 nor anything to start. */
    @Test
    fun whatIsNotKnownIsNotSaid() {
        // Otherwise Robolectric answers at once, without a binder.
        shadowOf(app as Application).declareComponentUnbindable(name)
        link.connect()
        assertEquals(RunState.Unknown, shown())
        connect()
        app.side.runtime.phase = VpnState.Phase.Running("/run/control.sock", null, 5)
        idle()
        link.onServiceDisconnected(name)
        assertEquals(RunState.Unknown, shown())
        assertFalse(controller.wanted)
        shadowOf(Looper.getMainLooper()).idleFor(BoundLink.PATIENCE_MS + 1, TimeUnit.MILLISECONDS)
        assertEquals("said at last", RunState.Failed(VpnFailure.SILENT), shown())
        connect()
        assertEquals(2, ups)
        assertEquals("a VPN long up has just been reached", true, controller.since?.let { it >= link.sinceMs } ?: true)
        assertFalse(link.silent)
    }

    /** Allowed in the system's settings while the app was closed: what was said of it is over, though
     * the page comes up before it reaches the VPN's process. */
    @Test
    fun aPermissionGivenMeanwhileIsNoticed() {
        val manager = app.getSystemService(NotificationManager::class.java)
        app.side.settings.localNetworkNotified = app.side.notifier.localNetworkBlocked("192.0.2.1")
        assertEquals(1, manager.activeNotifications.size)
        link.used(true)
        link.recheck()
        connect()
        assertEquals(0, manager.activeNotifications.size)
        assertFalse(app.side.settings.localNetworkNotified)
    }

    /** The switches of the notifications act in the process that posts them. */
    @Test
    fun aNotificationIsTurnedOffWhereItIsPosted() {
        connect()
        val manager = app.getSystemService(NotificationManager::class.java)
        fun shown() = manager.activeNotifications.map { it.notification.channelId }
        assertEquals(setOf(Notices.Channel.TellsWhy.id), link.state!!.notificationsOff)
        app.side.notifier.revoked()
        assertEquals(listOf(Notices.Channel.Revoked.id), shown())
        link.set(Notices.Channel.Revoked.id, false)
        idle()
        assertEquals("gone at once", emptyList<String>(), shown())
        app.side.notifier.revoked()
        assertEquals(emptyList<String>(), shown())
        assertEquals(setOf(Notices.Channel.TellsWhy.id, Notices.Channel.Revoked.id), link.state!!.notificationsOff)
        assertEquals("kept", link.state!!.notificationsOff, VpnSettings(app).notificationsOff)
        link.set(Notices.Channel.Revoked.id, true)
        idle()
        app.side.notifier.revoked()
        assertEquals(listOf(Notices.Channel.Revoked.id), shown())
    }

    /** Allowed only now, the VPN's own notification is to be posted again: the service watches this. */
    @Test
    fun itHearsThatNotificationsWereAllowed() {
        val manager = shadowOf(app.getSystemService(NotificationManager::class.java))
        connect()
        manager.setNotificationsEnabled(false)
        link.recheck()
        idle()
        assertFalse(app.side.notified)
        manager.setNotificationsEnabled(true)
        link.recheck()
        idle()
        assertTrue(app.side.notified)
    }

    /** What tells why was switched in the app once, and on its channel after that. */
    @Test
    fun whatToldWhyStaysAsItWas() {
        fun side() = VpnSide(app, scope, app.paths, app.side.importer, KernelStore(SampleKernel(), scope))
        val prefs = app.getSharedPreferences("vpn", Context.MODE_PRIVATE)
        val manager = app.getSystemService(NotificationManager::class.java)
        prefs.edit().clear().putBoolean("tells_why_notifications", true).commit()
        assertTrue(side().settings.notifies(Notices.Channel.TellsWhy))
        for ((importance, on) in listOf(NotificationManager.IMPORTANCE_DEFAULT to true, NotificationManager.IMPORTANCE_NONE to false)) {
            prefs.edit().clear().commit()
            manager.createNotificationChannel(NotificationChannel(NotificationChannels.TELLS_WHY_BEFORE, "以前的名字", importance))
            assertEquals(on, side().settings.notifies(Notices.Channel.TellsWhy))
            // Once: what the user chooses later is not undone.
            VpnSettings(app).set(Notices.Channel.TellsWhy.id, !on)
            assertEquals(!on, side().settings.notifies(Notices.Channel.TellsWhy))
        }
    }

    /** Read in the VPN's process when a page asks, and gone with that process. */
    @Test
    fun itsMemoryIsItsOwn() {
        connect()
        assertNull(link.memory)
        link.weigh()
        val end = System.currentTimeMillis() + 5_000
        while (link.memory == null && System.currentTimeMillis() < end) {
            Thread.sleep(10)
            idle()
        }
        assertNotNull(link.memory)
        link.onServiceDisconnected(name)
        assertNull(link.memory)
    }

    /** Robolectric has no pipes: what goes through them is in `apps/android/scripts/processes.sh`. */
    @Test
    fun filesAreKeptBesideAConfigurationOnly() {
        val config = app.paths.config.path
        val bytes = "{}".toByteArray()
        val files = app.side.beside(config)
        assertEquals("my_list.srs", files.keep(config, "my/list.srs", bytes))
        assertEquals("my_list-2.srs", files.keep(config, "my/list.srs", bytes))
        files.drop(config, "../rule-sets/my_list.srs")
        assertEquals(listOf("my_list-2.srs"), File(app.paths.config.parentFile, "rule-sets").list()!!.toList())
        for (elsewhere in listOf(File(app.filesDir, "state/device.jsonc"), File(app.paths.config.parentFile, "../state/device.jsonc"))) {
            assertThrows(IllegalArgumentException::class.java) { app.side.beside(elsewhere.path) }
        }
    }

    /** One file until this version: what the user had set there holds. */
    @Test
    fun settingsOfTheOneProcessAreTakenOver() {
        fun fresh() = app.getSharedPreferences("vpn", Context.MODE_PRIVATE).edit().clear().commit()
        val old = File(app.dataDir, "shared_prefs/settings.xml")
        fresh()
        old.writeText(
            """<?xml version='1.0' encoding='utf-8' standalone='yes' ?>
            <map>
                <boolean name="want_running" value="true" />
                <boolean name="start_at_boot" value="false" />
                <boolean name="speed_in_notification" value="false" />
                <boolean name="tile_added" value="true" />
                <boolean name="local_network_notified" value="true" />
                <long name="up_ms" value="1798199106116" />
                <string name="wash">#e7a13c 1.0</string>
            </map>""",
        )
        val before = old.readText()
        val s = VpnSettings(app)
        assertTrue(s.wantRunning && s.tileAdded && s.localNetworkNotified)
        assertFalse(s.startAtBoot || s.speedInNotification)
        assertEquals(1798199106116, s.upMs)
        assertEquals("the pages' file is not touched", before, old.readText())
        // Once: what is left there says nothing any more.
        s.wantRunning = false
        assertFalse(VpnSettings(app).wantRunning)
        // While the pages write, the whole of it is in the copy.
        fresh()
        old.renameTo(File("${old.path}.bak"))
        old.writeText("<map><boolean name=\"want_ru")
        assertTrue(VpnSettings(app).wantRunning)
        assertTrue(File("${old.path}.bak").delete())
        fresh()
        assertFalse("a new phone", VpnSettings(app).wantRunning)
        assertTrue(VpnSettings(app).startAtBoot)
    }
}
