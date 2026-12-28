package dev.rivulet.app

import android.os.Looper
import androidx.compose.runtime.snapshotFlow
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.vpn.VpnState
import dev.rivulet.control.Methods
import kotlinx.coroutines.launch
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** The process as the phone's start or the system brings it up: nobody has opened a page. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36])
class NoPageTest {
    /** The notification, the quick settings' switch and the Wi-Fi name all follow the state this way. */
    @Test
    fun whatFollowsTheStateHearsOfAChange() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        val seen = mutableListOf<VpnState.Phase>()
        val watching = app.scope.launch { snapshotFlow { app.side.runtime.phase }.collect(seen::add) }
        shadowOf(Looper.getMainLooper()).idle()
        app.side.runtime.phase = VpnState.Phase.Starting
        shadowOf(Looper.getMainLooper()).idle()
        assertEquals(listOf(VpnState.Phase.Stopped, VpnState.Phase.Starting), seen)
        watching.cancel()
    }

    /** A kernel with nothing else to do would tell of an expiry only when something happens. */
    @Test
    fun aKernelThatRunsIsAskedWhenAnExpiryIsDue() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        app.controller.start()
        for (i in 1..200) {
            shadowOf(Looper.getMainLooper()).idle()
            if (app.store.status.isOpen) break
            Thread.sleep(10)
        }
        val sample = app.sample!!
        assertFalse(Methods.attentionList.name in sample.calls)
        app.side.remindOfExpiries()
        shadowOf(Looper.getMainLooper()).idle()
        assertTrue(Methods.attentionList.name in sample.calls)
    }
}
