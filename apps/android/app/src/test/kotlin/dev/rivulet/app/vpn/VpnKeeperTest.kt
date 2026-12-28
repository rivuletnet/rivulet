package dev.rivulet.app.vpn

import android.app.ActivityManager
import android.app.Application
import android.app.ApplicationExitInfo
import android.app.Notification
import android.app.NotificationManager
import android.app.Service
import android.content.Intent
import android.os.Looper
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.TestApplication
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowVpnService

/** The VPN comes back after its process was killed, and only when the user had left it running. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36])
class VpnKeeperTest {
    private val app get() = ApplicationProvider.getApplicationContext<TestApplication>()

    /** The services started since the last look. */
    private fun started(): List<String> = generateSequence { shadowOf(app as Application).nextStartedService }.map { it.component!!.shortClassName }.toList()

    private fun restarted(): Int = Robolectric.buildService(VpnKeeper::class.java).create().get().onStartCommand(null, 0, 1)

    @Before
    fun aConfiguration() {
        app.paths.config.apply { parentFile!!.mkdirs(); writeText("{}") }
        ShadowVpnService.setPrepareResult(null)
        started()
    }

    @Test
    fun aKilledVpnStartsAgain() {
        app.side.settings.wantRunning = true
        assertEquals(Service.START_STICKY, restarted())
        assertEquals(listOf(".vpn.RivuletVpnService"), started())
    }

    @Test
    fun aStoppedVpnStaysOff() {
        app.side.settings.wantRunning = true
        app.side.vpn.stop()
        assertFalse(app.side.settings.wantRunning)
        assertEquals(Service.START_NOT_STICKY, restarted())
        assertEquals(emptyList<String>(), started())
    }

    /** Ended from the system's list of running apps: no code of the app ran, the system's record tells. */
    @Test
    fun theSystemsStopCounts() {
        app.side.settings.wantRunning = true
        shadowOf(app.getSystemService(ActivityManager::class.java)).addApplicationExitInfo("${app.packageName}:vpn", 7, ApplicationExitInfo.REASON_USER_REQUESTED, 0)
        // One from before the VPN came up says nothing about it.
        app.side.settings.upMs = Long.MAX_VALUE
        assertEquals(Service.START_STICKY, restarted())
        app.side.runtime.phase = VpnState.Phase.Stopped
        started()
        app.side.settings.upMs = 0
        assertEquals(Service.START_NOT_STICKY, restarted())
        assertFalse(app.side.settings.wantRunning)
        assertEquals(emptyList<String>(), started())
    }

    /** The system clearing the pages out of memory is on record as the user's wish too. */
    @Test
    fun theEndOfThePagesSaysNothingOfTheVpn() {
        fun exit(process: String, reason: Int) = shadowOf(app.getSystemService(ActivityManager::class.java)).addApplicationExitInfo(process, 7, reason, 0)
        exit("${app.packageName}:vpn", ApplicationExitInfo.REASON_SIGNALED)
        exit(app.packageName, ApplicationExitInfo.REASON_USER_REQUESTED)
        app.side.settings.wantRunning = true
        app.side.settings.upMs = 0
        assertEquals(Service.START_STICKY, restarted())
        assertEquals(listOf(".vpn.RivuletVpnService"), started())
    }

    /** Opened while the VPN is down with its process, the app brings it back; one that keeps ending is
     * left to the system, and told of. */
    @Test
    fun openingTheAppBringsItBack() {
        fun exit() = shadowOf(app.getSystemService(ActivityManager::class.java)).addApplicationExitInfo("${app.packageName}:vpn", 7, ApplicationExitInfo.REASON_CRASH_NATIVE, 0)
        // Robolectric's records are of the time 0.
        val vpn = VpnController(app, app.side.runtime, app.side.settings, clock = { 1_000 }) { true }
        app.side.settings.upMs = -1
        vpn.opened()
        assertEquals("the user had not left it on", emptyList<String>(), started())
        app.side.settings.wantRunning = true
        exit()
        exit()
        vpn.opened()
        assertEquals(VpnState.Phase.Starting, app.side.runtime.phase)
        vpn.opened()
        assertEquals("once", listOf(".vpn.RivuletVpnService"), started())
        assertNull(vpn.lostMs)
        app.side.runtime.phase = VpnState.Phase.Stopped
        exit()
        vpn.opened()
        assertEquals(emptyList<String>(), started())
        assertNotNull(vpn.lostMs)
        assertEquals(VpnState.Phase.Stopped, app.side.runtime.phase)
    }

    /** A page asks again for what is on already, or for a restart of what was stopped meanwhile. */
    @Test
    fun startingTwiceIsStartingOnce() {
        val service = Robolectric.buildService(RivuletVpnService::class.java).create().get()
        service.onStartCommand(Intent(RivuletVpnService.ACTION_RESTART), 0, 1)
        assertEquals(VpnState.Phase.Stopped, app.side.runtime.phase)
        assertFalse(app.side.settings.wantRunning)
        val up = VpnState.Phase.Running("/run/control.sock", null, 5)
        app.side.runtime.phase = up
        app.side.runtime.since = 5
        app.side.vpn.switchedOn()
        assertEquals(up, app.side.runtime.phase)
        assertEquals(5L, app.side.runtime.since)
    }

    /** The pages see the kernel's socket close while it ends, which must not look like a failure; and
     * what is switched on again before it has ended is not taken down with it. */
    @Test
    fun stoppingDoesNotTakeDownTheNextStart() {
        app.side.settings.wantRunning = true
        app.side.runtime.phase = VpnState.Phase.Running("/run/control.sock", null, 5)
        val service = Robolectric.buildService(RivuletVpnService::class.java).create().get()
        service.onStartCommand(Intent(RivuletVpnService.ACTION_STOP), 0, 1)
        assertEquals(VpnState.Phase.Stopping, app.side.runtime.phase)
        assertFalse(app.side.settings.wantRunning)
        app.side.vpn.stop()
        assertEquals(VpnState.Phase.Stopping, app.side.runtime.phase)
        app.side.vpn.switchedOn()
        // Told anew once the kernel has ended.
        app.side.runtime.phase = VpnState.Phase.Stopped
        settle { app.side.runtime.phase == VpnState.Phase.Starting }
        assertFalse(shadowOf(service).isStoppedBySelf)
    }

    /** A start the system has taken in while the service ends: it goes on with that one. */
    @Test
    fun aStartOnItsWayKeepsTheService() {
        app.side.settings.wantRunning = true
        val service = Robolectric.buildService(RivuletVpnService::class.java).create().get()
        service.onStartCommand(Intent(RivuletVpnService.ACTION_STOP), 0, 7)
        settle { shadowOf(service).isStoppedBySelf }
        assertEquals("not whatever came after it", 7, shadowOf(service).stopSelfId)
    }

    /** Stopped on the notification, it can be started again there; stopped elsewhere, nothing is left. */
    @Test
    fun theNotificationSwitchesItOnAgain() {
        val manager = app.getSystemService(NotificationManager::class.java)
        fun left() = manager.activeNotifications.filter { it.id == RivuletVpnService.STOPPED_ID }.map { it.notification }
        app.side.settings.wantRunning = true
        val service = Robolectric.buildService(RivuletVpnService::class.java).create().get()
        service.onStartCommand(Intent(RivuletVpnService.ACTION_STOP), 0, 1)
        settle { app.side.runtime.phase == VpnState.Phase.Stopped }
        assertEquals(emptyList<Notification>(), left())
        service.onStartCommand(Intent(RivuletVpnService.ACTION_STOP).putExtra(RivuletVpnService.EXTRA_STAYS, true), 0, 2)
        settle { left().isNotEmpty() }
        val notification = left().single()
        assertEquals("已停止", notification.extras.getString(Notification.EXTRA_TITLE))
        val start = notification.actions.single()
        assertEquals("启动", start.title)
        started()
        start.actionIntent.send()
        val asked = shadowOf(app as Application).nextStartedService
        assertEquals(RivuletVpnService.ACTION_START, asked.action)
        // Without the system's consent only a page can ask for it.
        ShadowVpnService.setPrepareResult(Intent("consent"))
        service.onStartCommand(Intent(RivuletVpnService.ACTION_STOP).putExtra(RivuletVpnService.EXTRA_STAYS, true), 0, 3)
        assertEquals("gone while it is acted on", 0, left().size)
        settle { left().isNotEmpty() }
        assertTrue(shadowOf(left().single().actions.single().actionIntent).isActivity)
    }

    /** The kernel's thread hands its result to the main one. */
    private fun settle(until: () -> Boolean) {
        for (i in 0 until 100) {
            shadowOf(Looper.getMainLooper()).idle()
            if (until()) return
            Thread.sleep(20)
        }
        fail("not settled")
    }

    /** After a crash the user closed the app in the system's dialog: said once, at the next opening. */
    @Test
    fun anEndNobodyAskedForIsTold() {
        fun exit(reason: Int) = shadowOf(app.getSystemService(ActivityManager::class.java)).addApplicationExitInfo("${app.packageName}:vpn", 7, reason, 0)
        app.side.settings.wantRunning = true
        app.side.vpn.lookBack()
        assertNull("no end on record", app.side.vpn.lostMs)
        exit(ApplicationExitInfo.REASON_CRASH)
        app.side.settings.upMs = Long.MAX_VALUE
        app.side.vpn.lookBack()
        assertNull("one from before says nothing", app.side.vpn.lostMs)
        app.side.settings.upMs = -5
        app.side.vpn.lookBack()
        assertNotNull(app.side.vpn.lostMs)
        app.side.vpn.cameUp()
        app.side.vpn.lookBack()
        assertNull("told once", app.side.vpn.lostMs)
        // Its next run is another matter; what the user stopped is not.
        app.side.settings.upMs = -4
        app.side.vpn.lookBack()
        assertNotNull(app.side.vpn.lostMs)
        app.side.vpn.stop()
        assertNull(app.side.vpn.lostMs)
        app.side.settings.upMs = -3
        app.side.vpn.lookBack()
        assertNull(app.side.vpn.lostMs)
        for (reason in listOf(ApplicationExitInfo.REASON_USER_REQUESTED, ApplicationExitInfo.REASON_PACKAGE_UPDATED)) {
            app.side.settings.wantRunning = true
            exit(reason)
            app.side.vpn.lookBack()
            assertNull(app.side.vpn.lostMs)
        }
    }

    /** The notification's 停止 goes to the service alone; the system may bring that one back too. */
    @Test
    fun theNotificationsStopCounts() {
        app.side.settings.wantRunning = true
        val service = Robolectric.buildService(RivuletVpnService::class.java).create().get()
        assertEquals(Service.START_NOT_STICKY, service.onStartCommand(Intent(RivuletVpnService.ACTION_STOP), 0, 1))
        assertFalse(app.side.settings.wantRunning)
        assertEquals(Service.START_NOT_STICKY, service.onStartCommand(null, 0, 2))
        assertEquals(Service.START_NOT_STICKY, restarted())
        assertEquals(emptyList<String>(), started())
    }
}
