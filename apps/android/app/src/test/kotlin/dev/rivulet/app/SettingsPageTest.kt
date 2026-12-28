package dev.rivulet.app

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.content.Intent
import android.provider.Settings
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** The settings on the real activity. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h800dp-xxhdpi")
class SettingsPageTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    /** Opened again after the VPN went down with the app: said, with 启动 beside it. */
    @Test
    fun theHomePageTellsOfAnUnexpectedEnd() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        app.side.settings.wantRunning = true
        app.side.settings.upMs = -5
        shadowOf(app.getSystemService(ActivityManager::class.java)).addApplicationExitInfo("${app.packageName}:vpn", 7, ApplicationExitInfo.REASON_CRASH, 0)
        ActivityScenario.launch<MainActivity>(Intent(app, MainActivity::class.java).putExtra("onboarded", true)).use {
            val told = hasText("上次意外断开了")
            compose.waitUntil(5_000) { compose.onAllNodes(told).fetchSemanticsNodes().isNotEmpty() }
            assertFalse(app.store.status.isOpen)
            compose.onNode(hasText("启动") and hasClickAction()).performClick()
            compose.waitUntil(5_000) { app.store.status.isOpen }
            compose.waitUntil(5_000) { compose.onAllNodes(told).fetchSemanticsNodes().isEmpty() }
        }
    }

    /** Where the switch is after that is each maker's own; whether it is on, only the running VPN knows. */
    @Test
    fun alwaysOnIsSetInTheSystem() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        val intent = Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", true).putExtra("page", "Settings")
        ActivityScenario.launch<MainActivity>(intent).use {
            val row = hasText("始终开启的 VPN") and hasText("系统设置") and hasClickAction()
            compose.waitUntil(5_000) { compose.onAllNodes(row).fetchSemanticsNodes().isNotEmpty() }
            compose.onNode(row).performClick()
            compose.waitForIdle()
            assertEquals(Settings.ACTION_VPN_SETTINGS, shadowOf(app).nextStartedActivity?.action)
            var on = true
            app.side.runtime.asked = { on }
            val open = hasText("始终开启的 VPN") and hasText("已打开")
            compose.waitUntil(5_000) { compose.onAllNodes(open).fetchSemanticsNodes().isNotEmpty() }
            // Turned off there: seen on the way back.
            on = false
            it.moveToState(Lifecycle.State.STARTED)
            it.moveToState(Lifecycle.State.RESUMED)
            compose.waitUntil(5_000) { compose.onAllNodes(row).fetchSemanticsNodes().isNotEmpty() }
        }
    }
}
