package dev.rivulet.app

import android.app.AlarmManager
import android.app.Application
import android.app.Notification
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.system.AttentionNotifier
import dev.rivulet.app.system.ExpiryAlarm
import dev.rivulet.app.system.ExpiryReminders
import dev.rivulet.app.system.ExpiryReminders.Expiry
import dev.rivulet.app.vpn.BootReceiver
import dev.rivulet.control.Conclusion
import dev.rivulet.control.RivuletJson
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** That a subscription is near its expiry and that it has passed are told once each, by the system's
 * alarm while no kernel runs. */
@RunWith(RobolectricTestRunner::class)
@Config(application = Application::class, sdk = [36])
class ExpiryRemindersTest {
    private val context = ApplicationProvider.getApplicationContext<Application>()
    private val manager = context.getSystemService(NotificationManager::class.java)
    private val day = 86_400_000L
    private var now = 1_000 * day
    private val reminders = ExpiryReminders(context) { now }
    private val notifier by lazy { AttentionNotifier(context, clock = { now }, reminded = reminders::told) }

    /** The alarm that waits; null for none. */
    private val alarm: Long? get() = shadowOf(context.getSystemService(AlarmManager::class.java)).scheduledAlarms.singleOrNull()?.also { assertEquals("not to wake for", AlarmManager.RTC, it.type) }?.triggerAtMs
    private val shown: Map<String, Notification> get() = manager.activeNotifications.associate { it.tag to it.notification }

    private val tell: (ExpiryReminders.Reminder) -> Boolean = { notifier.expiry(it) }

    private fun expiring(name: String, expireMs: Long, since: Long, kind: String = "subscription_expiring") = RivuletJson.decodeFromString(
        Conclusion.serializer(),
        """{"key":"$kind:subscription:$name","kind":"$kind","object":{"kind":"subscription","name":"$name"},"level":"needs_you","scope":"device",
           "evidence":{"count":1,"first_ms":$since,"last_ms":$since},"text":"conclusion.$kind","since_ms":$since,
           "args":{"subscription":"$name","expire_ms":"$expireMs"},"buttons":["open_subscription"]}""",
    )

    @Test
    fun nearAndPassedAreToldOnceEach() {
        val soon = Expiry("机场A", now + 5 * day, aheadMs = 3 * day)
        val later = Expiry("机场B", now + 9 * day)
        reminders.plan(listOf(later, soon))
        assertEquals(now + 2 * day, alarm)

        // Early, as after a restart of the phone: nothing yet, and it waits again.
        reminders.due { error("not yet") }
        assertEquals(now + 2 * day, alarm)

        now += 2 * day
        reminders.due(tell)
        val n = shown.getValue("subscription_expiring:subscription:机场A")
        assertEquals("订阅 机场A 快到期", n.extras.getCharSequence(Notification.EXTRA_TITLE).toString())
        assertEquals(Notices.Channel.Subscriptions.id, n.channelId)
        assertEquals("source:机场A", shadowOf(n.contentIntent).savedIntent.getStringExtra(MainActivity.EXTRA_OPEN))
        assertEquals("when it has passed", now + 3 * day, alarm)

        // The kernel runs again and says the same: not once more, and stopping leaves it there.
        manager.cancelAll()
        notifier.started(expiring("机场A", soon.expireMs, since = now + 5))
        assertTrue(shown.isEmpty())
        notifier.started(expiring("机场A", soon.expireMs + 30 * day, since = now + 9))
        assertEquals("renewed, and near again", setOf("subscription_expiring:subscription:机场A"), shown.keys)
        notifier.stopped()
        assertEquals(1, shown.size)

        // It passes, in the place of what said that it soon will.
        now += 3 * day
        reminders.due(tell)
        assertEquals(setOf("subscription_expired:subscription:机场A"), shown.keys)
        assertTrue(shown.values.single().extras.getCharSequence(Notification.EXTRA_TEXT).toString().endsWith("节点可能连不上"))
        manager.cancelAll()
        notifier.started(expiring("机场A", soon.expireMs, since = now + 5, kind = "subscription_expired"))
        assertTrue(shown.isEmpty())
        assertEquals("the other one's", now + 4 * day, alarm)

        // No subscription has an expiry any more.
        reminders.plan(emptyList())
        assertEquals(null, alarm)
        assertTrue(reminders.told("机场A", soon.expireMs, passed = false) && reminders.told("机场A", soon.expireMs, passed = true))
        assertFalse(reminders.told("机场B", later.expireMs, passed = true))
    }

    /** The provider a configuration follows is on the configuration's page, not among the sources. */
    @Test
    fun theProviderAConfigurationFollowsOpensTheConfiguration() {
        reminders.plan(listOf(Expiry("机场A", now + day, managed = true)))
        now += day
        reminders.due(tell)
        assertEquals("config", shadowOf(shown.getValue("subscription_expired:subscription:机场A").contentIntent).savedIntent.getStringExtra(MainActivity.EXTRA_OPEN))
    }

    /** The phone was off meanwhile, or a kernel runs and tells of it itself. */
    @Test
    fun whatIsOverIsNotToldTwice() {
        reminders.plan(listOf(Expiry("机场A", now + 5 * day, aheadMs = 3 * day), Expiry("机场B", now + 7 * day), Expiry("near already", now + day, aheadMs = 3 * day)))
        assertEquals("the kernel told that it is near", now + day, alarm)
        now += 6 * day
        val told = mutableListOf<Pair<String, Boolean>>()
        reminders.due { told.add(it.name to it.passed) }
        assertEquals("only that it has passed", listOf("机场A" to true, "near already" to true), told)
        now += day
        reminders.due { false }
        assertFalse("the kernel tells", reminders.told("机场B", now, passed = true))
        assertEquals(null, alarm)
    }

    @Test
    @Config(application = TestApplication::class, sdk = [36])
    fun theAlarmAndTheStartOfThePhoneTell() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        val at = System.currentTimeMillis()
        // Kept from when the kernel ran, as time does not go on here.
        ExpiryReminders(app) { at - 10 * day }.plan(listOf(Expiry("机场A", at - day), Expiry("机场B", at + day)))
        BootReceiver().onReceive(app, Intent(Intent.ACTION_BOOT_COMPLETED))
        val told = app.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        assertEquals(listOf("subscription_expired:subscription:机场A"), told.activeNotifications.map { it.tag })
        ExpiryAlarm().onReceive(app, Intent())
        assertEquals(1, told.activeNotifications.size)
        assertTrue(app.side.expiries.told("机场A", at - day, passed = true))
    }
}
