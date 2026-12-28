package dev.rivulet.app

import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Intent
import android.provider.Settings
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performSemanticsAction
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Notices
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** The notifications' switches on the real activity, with the system's side as it may be. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h800dp-xxhdpi")
class NotificationsPageTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<TestApplication>()
    private val manager = app.getSystemService(NotificationManager::class.java)

    private fun settings(scenario: (ActivityScenario<MainActivity>) -> Unit) {
        val intent = Intent(app, MainActivity::class.java).putExtra("onboarded", true).putExtra("start", true).putExtra("page", "Settings")
        ActivityScenario.launch<MainActivity>(intent).use(scenario)
    }

    private fun await(m: SemanticsMatcher) = compose.waitUntil(5_000) { compose.onAllNodes(m).fetchSemanticsNodes().isNotEmpty() }

    private fun row(value: String) = hasText("通知") and hasText(value) and hasClickAction()

    private fun open(value: String) {
        await(row(value))
        compose.onNode(row(value)).performClick()
        await(hasText("要你处理"))
    }

    private fun switch(title: String): SemanticsNodeInteraction {
        val m = hasText(title) and isToggleable()
        compose.onNode(hasScrollToNodeAction() and hasAnyDescendant(hasText("要你处理") or isToggleable())).performScrollToNode(m)
        return compose.onNode(m)
    }

    /** Not where it is, which may be under the bar at the bottom. */
    private fun tap(title: String) {
        switch(title).performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
    }

    private fun on(title: String) = switch(title).fetchSemanticsNode().config.getOrNull(SemanticsProperties.ToggleableState) == ToggleableState.On

    private fun returned(s: ActivityScenario<MainActivity>) {
        s.moveToState(Lifecycle.State.STARTED)
        s.moveToState(Lifecycle.State.RESUMED)
        compose.waitForIdle()
    }

    private val titles = (Notices.Channel.entries - Notices.Channel.Update).map { it.label } + "通知栏显示网速"

    @Test
    fun eachIsSwitchedInTheApp() = settings { s ->
        open("已开 9 项")
        assertEquals(titles - "变慢或失败变多", titles.filter(::on))
        tap("节点和组")
        tap("收到文件")
        tap("变慢或失败变多")
        tap("通知栏显示网速")
        compose.waitForIdle()
        assertEquals(setOf(Notices.Channel.Nodes.id), app.link.state!!.notificationsOff)
        assertFalse(app.settings.filesNotified || app.side.settings.speedInNotification)
        assertEquals(listOf("节点和组", "收到文件", "通知栏显示网速"), titles.filterNot(::on))
        assertNull("nothing for the system", shadowOf(app).nextStartedActivity)
        s.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        await(row("已开 7 项"))
    }

    /** One turned off in the system is off whatever the app has, and is turned on there. */
    @Test
    fun whatTheSystemHoldsBackIsOff() {
        val c = Notices.Channel.Subscriptions
        manager.deleteNotificationChannel(c.id)
        manager.createNotificationChannel(NotificationChannel(c.id, c.label, NotificationManager.IMPORTANCE_NONE))
        settings { s ->
            open("已开 8 项")
            assertFalse(on(c.label))
            tap(c.label)
            val there = shadowOf(app).nextStartedActivity
            assertEquals(Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS, there.action)
            assertEquals(c.id, there.getStringExtra(Settings.EXTRA_CHANNEL_ID))
            returned(s)
            assertFalse("left as it was", on(c.label))
            manager.getNotificationChannel(c.id).importance = NotificationManager.IMPORTANCE_DEFAULT
            returned(s)
            assertTrue(on(c.label))
        }
    }

    @Test
    fun withoutThePermissionNoneIsOn() {
        shadowOf(manager).setNotificationsEnabled(false)
        // Refused before: the system asks no more.
        app.settings.notificationsRefused = true
        settings { s ->
            open("没打开")
            compose.onNode(hasText("系统已关闭")).assertExists()
            assertEquals(emptyList<String>(), titles.filter(::on))
            tap("节点和组")
            assertEquals(Settings.ACTION_APP_NOTIFICATION_SETTINGS, shadowOf(app).nextStartedActivity.action)
            shadowOf(manager).setNotificationsEnabled(true)
            returned(s)
            compose.onNode(hasText("系统已允许")).performClick()
            assertEquals(Settings.ACTION_APP_NOTIFICATION_SETTINGS, shadowOf(app).nextStartedActivity.action)
            assertEquals(titles - "变慢或失败变多", titles.filter(::on))
        }
    }
}
