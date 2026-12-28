package dev.rivulet.app

import android.app.Activity
import android.app.Application
import android.content.Intent
import android.content.pm.PackageManager
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.system.LocalNetwork
import org.junit.After
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowVpnService

/** What the system asks for the app, on the real activity: the VPN, and the local network of Android 17. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36])
class SystemQuestionsTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private val app get() = ApplicationProvider.getApplicationContext<TestApplication>()
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun androidSeventeen() {
        app.localNetwork = LocalNetwork(app, app.settings, { null }, {}, demanded = true)
    }

    @After
    fun close() = scenario.close()

    private fun launch(onboarded: Boolean = true) {
        scenario = ActivityScenario.launch(Intent(app, MainActivity::class.java).putExtra("onboarded", onboarded))
        compose.waitForIdle()
    }

    private fun <T> onActivity(what: (MainActivity) -> T): T {
        var result: T? = null
        scenario.onActivity { result = what(it) }
        compose.waitForIdle()
        @Suppress("UNCHECKED_CAST")
        return result as T
    }

    /** The code of the request for the local network this activity made last, if it did. */
    private fun local(): Int? = onActivity { a -> shadowOf(a).lastRequestedPermission?.takeIf { LocalNetwork.PERMISSION in it.requestedPermissions }?.requestCode }

    /** The code of the request for the VPN this activity made since the last look, if it did. */
    private fun vpn(): Int? = onActivity { a -> generateSequence { shadowOf(a).nextStartedActivityForResult }.firstOrNull { it.intent.action == "consent" }?.requestCode }

    private fun answer(code: Int, granted: Boolean) {
        if (granted) shadowOf(app as Application).grantPermissions(LocalNetwork.PERMISSION)
        onActivity {
            it.onRequestPermissionsResult(code, arrayOf(LocalNetwork.PERMISSION), intArrayOf(if (granted) PackageManager.PERMISSION_GRANTED else PackageManager.PERMISSION_DENIED))
        }
    }

    private fun awayAndBack() {
        scenario.moveToState(Lifecycle.State.CREATED)
        scenario.moveToState(Lifecycle.State.RESUMED)
        compose.waitForIdle()
    }

    private fun openImport() {
        onActivity { app.openImport() }
    }

    /** Turned while the system asks, the activity is another one: it waits for the same answer. */
    @Test
    fun aRefusalIsNotAskedAboutAgain() {
        launch()
        assertNull("nothing says why yet", local())
        openImport()
        val code = checkNotNull(local())
        scenario.recreate()
        compose.waitForIdle()
        assertNull("asked twice", local())
        answer(code, granted = false)
        assertFalse(app.localNetwork.asking)
        assertTrue(app.settings.localNetworkAsked)
        awayAndBack()
        scenario.recreate()
        openImport()
        assertNull(local())
    }

    /** In the guide of a new phone as well; nothing further once allowed. */
    @Test
    fun allowedItIsDone() {
        launch(onboarded = false)
        answer(checkNotNull(local()), granted = true)
        assertTrue(app.localNetwork.granted)
        scenario.recreate()
        assertNull(local())
    }

    /** The app was left with the question open and the system took it away: it is asked where it is
     * needed next. */
    @Test
    fun aQuestionTakenAwayIsAskedAgain() {
        launch()
        openImport()
        val code = checkNotNull(local())
        onActivity { it.onRequestPermissionsResult(code, emptyArray(), intArrayOf()) }
        assertFalse(app.settings.localNetworkAsked)
        openImport()
        assertNotNull(local())
    }

    /** Opened by the quick settings to start the VPN, on a phone that has allowed nothing yet. */
    @Test
    fun oneQuestionAfterAnother() {
        ShadowVpnService.setPrepareResult(Intent("consent"))
        app.vpn.start()
        app.openImport()
        launch()
        val consent = checkNotNull(vpn())
        assertNull("over the other", local())
        scenario.recreate()
        compose.waitForIdle()
        assertNull("asked twice", vpn())
        assertNull(local())
        onActivity { it.activityResultRegistry.dispatchResult(consent, Activity.RESULT_CANCELED, null) }
        assertNull(app.vpn.permissionRequest)
        val code = checkNotNull(local())
        // The other way round: started while the local network is asked for.
        onActivity { app.vpn.start() }
        assertNull(vpn())
        answer(code, granted = false)
        assertNotNull(vpn())
        ShadowVpnService.setPrepareResult(null)
    }
}
