package dev.rivulet.app

import android.content.Intent
import android.os.Looper
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.model.ConnectionsModel
import dev.rivulet.app.model.HomeModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LogsModel
import dev.rivulet.app.model.RestingConnection
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.system.ScreenLight
import dev.rivulet.app.vpn.RivuletVpnService
import dev.rivulet.control.EventKind
import dev.rivulet.control.Methods
import dev.rivulet.control.ModeChange
import dev.rivulet.control.Notice
import dev.rivulet.control.TaildropQuery
import dev.rivulet.control.call
import java.time.Duration
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** What the app leaves alone while nobody looks at it. */
@OptIn(ExperimentalCoroutinesApi::class)
class RestTest {
    private val now = 1_800_000_000_000L
    private val files = setOf(EventKind.TaildropReceived, EventKind.TaildropSending, EventKind.TailscaleStatus)

    private class Pages(val sample: SampleKernel, val connection: RestingConnection, val store: KernelStore)

    private fun TestScope.pages(): Pages {
        val sample = SampleKernel(schema = Repo.configSchema, now = now)
        val connection = RestingConnection(sample)
        val store = KernelStore(connection, backgroundScope, clock = { now })
        SampleController(sample, clock = { now }).start()
        store.start()
        advanceTimeBy(1000)
        return Pages(sample, connection, store)
    }

    @Test
    fun theKernelHearsNothingFromPagesNobodySees() = runTest(UnconfinedTestDispatcher()) {
        val p = pages()
        val home = HomeModel(p.store, backgroundScope, clock = { now })
        home.attach()
        advanceTimeBy(1000)
        p.connection.rest(true)
        val asked = p.sample.calls.size
        assertEquals(files, p.sample.subscriptions.last())
        // One that polls asks once and waits; a page that wants more events is not heard either.
        var answered = false
        backgroundScope.launch { p.store.loadState(); answered = true }
        p.store.setPageKinds("page", setOf(EventKind.Log))
        p.sample.push(Notice.Payload.ModeChanged(ModeChange(mode = "global", previous = "rule")))
        advanceTimeBy(600_000)
        assertFalse(answered)
        assertEquals(asked, p.sample.calls.size)
        assertEquals(files, p.sample.subscriptions.last())
        // Files that arrive are taken in all the same.
        p.store.connection.call(Methods.tailscaleFileList, TaildropQuery())
        assertEquals("tailscale.file.list", p.sample.calls.last())
    }

    @Test
    fun allIsReadAgainOnceOneIsBack() = runTest(UnconfinedTestDispatcher()) {
        val p = pages()
        p.connection.rest(true)
        val asked = p.sample.calls.size
        p.connection.rest(false)
        advanceTimeBy(1000)
        assertTrue(p.sample.calls.drop(asked).containsAll(listOf("daemon.info", "state.get", "config.get", "conclusions.list")))
        assertEquals(p.store.wantedKinds, p.sample.subscriptions.last())
    }

    @Test
    fun longListsGoUnlessAPageShowsThem() = runTest(UnconfinedTestDispatcher()) {
        val store = pages().store
        val flows = ConnectionsModel(store, backgroundScope, clock = { now })
        val logs = LogsModel(store, backgroundScope)
        flows.attach()
        logs.attach()
        advanceTimeBy(1000)
        flows.rest()
        logs.rest()
        assertTrue(flows.rows.isNotEmpty() && logs.entries.isNotEmpty())
        flows.detach()
        logs.detach()
        flows.rest()
        logs.rest()
        assertTrue(flows.rows.isEmpty() && logs.entries.isEmpty() && !flows.loaded && !logs.loaded)
        // As at first.
        flows.attach()
        logs.attach()
        advanceTimeBy(1000)
        assertTrue(flows.rows.isNotEmpty() && logs.entries.isNotEmpty())
        flows.detach()
        logs.detach()
    }

    /** The VPN's process keeps no copy of what only pages show, and its notification says the same. */
    @Test
    fun theNotificationNeedsLittleOfTheKernel() = runTest(UnconfinedTestDispatcher()) {
        val whole = pages().store
        val sample = SampleKernel(schema = Repo.configSchema, now = now)
        val store = KernelStore(sample, backgroundScope, KernelStore.Reads.Notification)
        SampleController(sample, clock = { now }).start()
        store.start()
        advanceTimeBy(1000)
        assertEquals(setOf("daemon.info", "state.get", "config.get", "managed.status", "network.list", "conclusions.list", "update.status"), sample.calls.toSet())
        assertEquals(KernelStore.NOTIFICATION_KINDS, sample.subscriptions.last())
        assertTrue(store.catalog.isEmpty && store.summary.components.isEmpty() && store.device == null)
        assertEquals(whole.conclusions, store.conclusions)
        assertEquals(whole.summary.matchesWifiName, store.summary.matchesWifiName)
        for (mode in listOf("rule", "global", "direct")) {
            whole.apply(Notice(generation = 0, payload = Notice.Payload.ModeChanged(ModeChange(mode = mode, previous = "rule"))))
            store.apply(Notice(generation = 0, payload = Notice.Payload.ModeChanged(ModeChange(mode = mode, previous = "rule"))))
            assertEquals(RivuletVpnService.title(whole), RivuletVpnService.title(store))
        }
    }
}

@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36])
class LeavingTest {
    private val app = ApplicationProvider.getApplicationContext<TestApplication>()
    private fun idle(ms: Long = 0) = shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(ms))

    @Test
    fun theAppRestsAWhileAfterItWasLeft() {
        ActivityScenario.launch(MainActivity::class.java).use { activity ->
            idle(100)
            activity.moveToState(Lifecycle.State.CREATED)
            idle(RivuletApplication.REST_AFTER_MS - 500)
            assertFalse("back at once", app.resting)
            idle(1000)
            assertTrue(app.resting)
            activity.moveToState(Lifecycle.State.RESUMED)
            idle()
            assertFalse(app.resting)
            // Files shared from another app are for a page as well.
            activity.moveToState(Lifecycle.State.CREATED)
            idle(RivuletApplication.REST_AFTER_MS + 1000)
            assertTrue(app.resting)
            ActivityScenario.launch(ShareActivity::class.java).use {
                idle()
                assertFalse(app.resting)
            }
            activity.moveToState(Lifecycle.State.RESUMED)
            idle()
            // Turned, it was never left.
            activity.recreate()
            idle(RivuletApplication.REST_AFTER_MS + 1000)
            assertFalse(app.resting)
        }
    }

    @Test
    fun theScreenGoesDarkAndLightAgain() {
        val screen = ScreenLight(app)
        screen.start()
        assertTrue(screen.on)
        app.sendBroadcast(Intent(Intent.ACTION_SCREEN_OFF))
        idle()
        assertFalse(screen.on)
        app.sendBroadcast(Intent(Intent.ACTION_SCREEN_ON))
        idle()
        assertTrue(screen.on)
        screen.stop()
        app.sendBroadcast(Intent(Intent.ACTION_SCREEN_OFF))
        idle()
        assertTrue(screen.on)
    }
}
