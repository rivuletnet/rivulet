package dev.rivulet.app

import android.app.Application
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Intent
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.system.AttentionActions
import dev.rivulet.app.system.AttentionNotifier
import dev.rivulet.app.system.ExpiryReminders
import dev.rivulet.app.system.NotificationChannels
import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionEnded
import dev.rivulet.control.RivuletJson
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(application = Application::class, sdk = [36])
class AttentionNotifierTest {
    private val context = ApplicationProvider.getApplicationContext<Application>()
    private val manager = context.getSystemService(NotificationManager::class.java)
    private var now = 100_000L
    private var inUse = false
    private val off = Notices.Channel.entries.filterNot { it.onByDefault }.toMutableSet()
    private val notifier by lazy { AttentionNotifier(context, toldInApp = { inUse }, on = { it !in off }, clock = { now }) }

    private fun conclusion(
        kind: String, objectKind: String, name: String, args: String, level: String = "needs_you",
        buttons: String = "[]", since: Long = 1, quiet: Boolean = false,
    ) = RivuletJson.decodeFromString(
        Conclusion.serializer(),
        """{"key":"$kind:x","kind":"$kind","object":{"kind":"$objectKind","name":"$name"},"level":"$level","scope":"device",
           "evidence":{"count":1,"first_ms":$since,"last_ms":$since},"text":"conclusion.$kind","since_ms":$since,"quiet":$quiet,
           "args":$args,"buttons":$buttons}""",
    )

    private fun nodeDown(failures: Int = 4, since: Long = 1, quiet: Boolean = false) = conclusion(
        "node_down", "node", "hk", """{"outbound":"hk","group":"proxy","stage":"tls","failures":"$failures","window_ms":"12000"}""",
        buttons = """["open_group"]""", since = since, quiet = quiet,
    )

    private fun ended(kind: String) = RivuletJson.decodeFromString(
        ConclusionEnded.serializer(),
        """{"key":"$kind:x","kind":"$kind","object":{"kind":"group","name":"auto"},"level":"needs_you","scope":"device",
           "evidence":{"count":1,"first_ms":1,"last_ms":1},"text":"conclusion.$kind","since_ms":1,"ended":"recovered","ended_ms":2}""",
    )

    private val groupDown = conclusion("group_down", "group", "auto", """{"group":"auto","members":"3","failed_members":"3"}""")

    private val shown: Map<String, Notification>
        get() = manager.activeNotifications.filter { it.id == AttentionNotifier.ATTENTION_ID }.associate { it.tag to it.notification }

    private fun Notification.title() = extras.getCharSequence(Notification.EXTRA_TITLE).toString()
    private fun Notification.body() = extras.getCharSequence(Notification.EXTRA_TEXT)?.toString()

    @Test
    fun channelsAreInTheirGroups() {
        val retired = listOf("attention_diagnosis", "attention_login")
        retired.forEach { manager.createNotificationChannel(NotificationChannel(it, it, NotificationManager.IMPORTANCE_DEFAULT)) }
        NotificationChannels.create(context)
        val channels = manager.notificationChannels.associateBy { it.id }
        assertFalse("only with a source of updates", Notices.Channel.Update.id in channels)
        NotificationChannels.createUpdate(context)
        assertEquals("软件更新", manager.getNotificationChannel(Notices.Channel.Update.id).name)
        assertEquals(NotificationManager.IMPORTANCE_LOW, manager.getNotificationChannel(Notices.Channel.Update.id).importance)
        for (c in Notices.Channel.entries - Notices.Channel.Update) {
            val channel = channels.getValue(c.id)
            assertEquals(c.label, channel.name)
            assertEquals(c.group.id, channel.group)
            val importance = when (c.weight) {
                Notices.Weight.High -> NotificationManager.IMPORTANCE_HIGH
                Notices.Weight.Plain -> NotificationManager.IMPORTANCE_DEFAULT
                Notices.Weight.Silent -> NotificationManager.IMPORTANCE_LOW
            }
            assertEquals(c.id, importance, channel.importance)
        }
        assertEquals(Notices.Group.entries.map { it.id }.toSet(), manager.notificationChannelGroups.map { it.id }.toSet())
        assertEquals(setOf(Notices.Channel.TellsWhy), Notices.Channel.entries.filter { it.group == Notices.Group.TellsWhy }.toSet())
        assertTrue(retired.none { it in channels })
    }

    /** What was chosen in the system's settings with an earlier version stands: by its identifier
     * the system keeps a channel's, and the two that are new take over from the ones before. */
    @Test
    fun anUpdateKeepsWhatWasChosen() {
        val kept = listOf("attention_nodes", "attention_device", "attention_subscriptions", "attention_rule_sets", "attention_tailscale", "attention_viewing", "vpn_revoked")
        val new = listOf(Notices.Channel.TellsWhy, Notices.Channel.Files, Notices.Channel.Update)
        assertEquals(kept, Notices.Channel.entries.filter { it !in new }.map { it.id })
        manager.createNotificationChannel(NotificationChannel("attention_device", "以前的名字", NotificationManager.IMPORTANCE_NONE))
        manager.createNotificationChannel(NotificationChannel(NotificationChannels.TELLS_WHY_BEFORE, "以前的名字", NotificationManager.IMPORTANCE_LOW))
        NotificationChannels.create(context)
        assertEquals("网络", manager.getNotificationChannel("attention_device").name)
        assertFalse(NotificationChannels.open(context, "attention_device"))
        assertEquals(NotificationManager.IMPORTANCE_LOW, manager.getNotificationChannel(Notices.Channel.TellsWhy.id).importance)
        assertEquals(true, NotificationChannels.takeOver(context))
        assertNull("once", NotificationChannels.takeOver(context))
        // Left as it was, it was off: that is the app's switch now, and the channel lets it through.
        manager.deleteNotificationChannel(Notices.Channel.TellsWhy.id)
        manager.createNotificationChannel(NotificationChannel(NotificationChannels.TELLS_WHY_BEFORE, "以前的名字", NotificationManager.IMPORTANCE_NONE))
        NotificationChannels.create(context)
        assertEquals(false, NotificationChannels.takeOver(context))
        assertTrue(NotificationChannels.open(context, Notices.Channel.TellsWhy.id))
    }

    @Test
    fun whatNeedsTheUserAlertsOnceAndAQuietOneNotAtAll() {
        notifier.started(nodeDown())
        val n = shown.getValue("node_down:x")
        assertEquals("hk 连不上", n.title())
        assertEquals("12 秒内 4 次握手失败", n.body())
        assertEquals(Notices.Channel.Nodes.id, n.channelId)
        assertTrue(n.flags and Notification.FLAG_ONLY_ALERT_ONCE != 0)
        // The same conclusion again (a reconnect, a restart) does not post again.
        notifier.started(nodeDown())
        assertSame(n, shown.getValue("node_down:x"))
        // Swiped away, it stays away when it starts again.
        manager.cancel("node_down:x", AttentionNotifier.ATTENTION_ID)
        notifier.started(nodeDown())
        assertTrue(shown.isEmpty())
        // Holding again later alerts again, unless it is quiet.
        notifier.started(nodeDown(since = 2, quiet = true))
        assertTrue(shown.isEmpty())
        notifier.started(nodeDown(since = 3))
        assertEquals(setOf("node_down:x"), shown.keys)
    }

    /** The system opens the login page itself; the app still says so in its own notices. */
    @Test
    fun aNetworkThatWantsALoginIsNotNotified() {
        val portal = conclusion("captive_portal", "network", "n1", """{"portal":"http://portal.example"}""", buttons = """["login","temporary_direct"]""", since = now)
        notifier.started(portal)
        notifier.reconcile(listOf(portal))
        assertTrue(shown.isEmpty())
        assertEquals(listOf("登录", "临时直连"), Notices.note(portal).buttons.map { it.label })
    }

    @Test
    fun whatTellsWhyOnlyWhenTurnedOn() {
        val slow = conclusion(
            "service_down", "site", "YouTube", """{"service":"YouTube","outbounds":"hk","failure_rate":"0.5"}""", level = "tells_why",
        )
        notifier.started(slow)
        assertTrue(shown.isEmpty())
        off -= Notices.Channel.TellsWhy
        notifier.started(slow.copy(sinceMs = 5))
        assertEquals(Notices.Channel.TellsWhy.id, shown.getValue("service_down:x").channelId)
        // What the kernel handled is never notified.
        notifier.started(conclusion("ipv6_unreachable", "network", "n1", "{}", level = "handled", since = 6))
        assertFalse("ipv6_unreachable:x" in shown)
    }

    /** Every way one of them comes about asks its switch. */
    @Test
    fun whatIsTurnedOffIsNotPosted() {
        off += Notices.Channel.entries
        notifier.started(nodeDown())
        notifier.updated(nodeDown(failures = 9))
        notifier.reconcile(listOf(nodeDown(since = now)))
        notifier.revoked()
        assertFalse(notifier.localNetworkBlocked("192.168.31.50"))
        assertFalse(notifier.expiry(ExpiryReminders.Reminder("机场A", now, passed = true, atMs = now)))
        assertTrue(shown.isEmpty())
        off -= Notices.Channel.Network
        assertTrue(notifier.localNetworkBlocked("192.168.31.50"))
        off -= Notices.Channel.Revoked
        notifier.revoked()
        assertEquals(setOf(Notices.Channel.Network.id, Notices.Channel.Revoked.id), shown.values.map { it.channelId }.toSet())
    }

    @Test
    fun turningOneOffTakesItsOwnAway() {
        notifier.started(nodeDown())
        notifier.started(groupDown)
        notifier.revoked()
        NotificationChannels.clear(context, Notices.Channel.Nodes)
        assertEquals(setOf(AttentionNotifier.REVOKED_TAG), shown.keys)
    }

    @Test
    fun theAppInUseTellsItself() {
        inUse = true
        notifier.started(nodeDown())
        notifier.localNetworkBlocked("192.168.31.50")
        assertTrue(shown.isEmpty())
        // Told there, it is not notified when the app is left; what begins then is.
        inUse = false
        notifier.started(nodeDown())
        notifier.reconcile(listOf(nodeDown()))
        assertTrue(shown.isEmpty())
        notifier.started(nodeDown(since = 2))
        assertEquals(setOf("node_down:x"), shown.keys)
        // Losing the VPN is told by the system also while the app is open.
        inUse = true
        notifier.revoked()
        assertTrue(AttentionNotifier.REVOKED_TAG in shown)
    }

    @Test
    fun updatesReplaceInPlaceAndEndsRemove() {
        notifier.started(nodeDown())
        notifier.updated(nodeDown(failures = 9))
        assertEquals("12 秒内 9 次握手失败", shown.getValue("node_down:x").body())
        assertEquals(1, shown.size)
        // Not brought back after a swipe.
        manager.cancel("node_down:x", AttentionNotifier.ATTENTION_ID)
        notifier.updated(nodeDown(failures = 10))
        assertTrue(shown.isEmpty())
        // An update of one not shown leaves it to the reconciliation.
        notifier.updated(groupDown)
        assertTrue(shown.isEmpty())
        notifier.started(groupDown)
        notifier.ended(ended("group_down"))
        assertTrue(shown.isEmpty())
    }

    @Test
    fun reconcilingPostsWhatBeganJustNow() {
        notifier.started(nodeDown())
        notifier.started(groupDown)
        val fresh = conclusion("rule_set_empty", "rule_set", "ads", """{"rule_set":"ads"}""", since = now - 60_000)
        val old = conclusion("subscription_expired", "subscription", "机场A", """{"subscription":"机场A"}""", since = now - 60_001)
        // Missed while disconnected: node_down ended, the rule set and the subscription began.
        // What began within the last minute is posted; older ones show only in the app.
        notifier.reconcile(listOf(groupDown, fresh, old))
        assertEquals(setOf("group_down:x", "rule_set_empty:x"), shown.keys)
        // The node's record is gone with it: when it holds again, it alerts.
        notifier.started(nodeDown())
        assertTrue("node_down:x" in shown)
        // The older one alerts once it begins again.
        now += 1
        notifier.reconcile(listOf(nodeDown(), groupDown, fresh, old))
        assertFalse("subscription_expired:x" in shown)
        notifier.started(old)
        assertTrue("subscription_expired:x" in shown)
        // The VPN stopping takes them down and keeps them remembered; an expiry goes on without it.
        notifier.stopped()
        assertEquals(setOf("subscription_expired:x"), shown.keys)
        notifier.reconcile(listOf(nodeDown(), groupDown))
        assertTrue(shown.isEmpty())
    }

    @Test
    fun theKernelsButtonsAndTapsOpenWhatItIsAbout() {
        notifier.started(nodeDown())
        val node = shown.getValue("node_down:x")
        val open = shadowOf(node.actions.single().actionIntent)
        assertEquals("换节点", node.actions.single().title)
        assertTrue(open.isActivity)
        assertEquals(MainActivity::class.java.name, open.savedIntent.component?.className)
        assertEquals("group:proxy", open.savedIntent.getStringExtra(MainActivity.EXTRA_OPEN))
        assertEquals("group:proxy", shadowOf(node.contentIntent).savedIntent.getStringExtra(MainActivity.EXTRA_OPEN))

        notifier.started(
            conclusion("tailscale_needs_login", "endpoint", "ts", """{"endpoint":"ts","login_url":"https://login.example/a"}""", buttons = """["login"]"""),
        )
        val (login, unwanted) = shown.getValue("tailscale_needs_login:x").actions.map { shadowOf(it.actionIntent).savedIntent }
        assertEquals("remove_endpoint:ts", unwanted.getStringExtra(MainActivity.EXTRA_OPEN))
        assertEquals(Intent.ACTION_VIEW, login.action)
        assertEquals("https://login.example/a", login.dataString)

        notifier.started(conclusion("managed_failed", "device", "provider.example", """{"host":"provider.example","category":"http"}""", buttons = """["retry_managed"]"""))
        val retry = shadowOf(shown.getValue("managed_failed:x").actions.single().actionIntent)
        assertTrue(retry.isBroadcast)
        assertEquals(AttentionActions::class.java.name, retry.savedIntent.component?.className)
        assertEquals(AttentionNotifier.ACTION_RETRY_MANAGED, retry.savedIntent.action)

        // Without the kernel's buttons, none; a tap opens the object.
        notifier.started(groupDown)
        val group = shown.getValue("group_down:x")
        assertNull(group.actions)
        assertEquals("group:auto", shadowOf(group.contentIntent).savedIntent.getStringExtra(MainActivity.EXTRA_OPEN))
    }

    @Test
    fun anotherVpnTakingOverIsTheAppsOwn() {
        notifier.started(nodeDown())
        notifier.revoked()
        val revoked = manager.activeNotifications.single { it.tag == AttentionNotifier.REVOKED_TAG }.notification
        assertEquals(Notices.Channel.Revoked.id, revoked.channelId)
        assertEquals("VPN 已断开", revoked.title())
        assertEquals("别的 VPN 或系统设置关掉了 Rivulet", revoked.body())
        val reconnect = shadowOf(revoked.actions.single().actionIntent)
        assertEquals("重新连接", revoked.actions.single().title)
        assertTrue(reconnect.isActivity)
        assertTrue(reconnect.savedIntent.getBooleanExtra(MainActivity.EXTRA_START, false))
        // The kernel stopped with the VPN: its conclusions go, this one stays until the VPN runs again.
        notifier.stopped()
        assertEquals(setOf(AttentionNotifier.REVOKED_TAG), shown.keys)
        notifier.reconcile(emptyList())
        assertEquals(setOf(AttentionNotifier.REVOKED_TAG), shown.keys)
        notifier.started()
        assertFalse(AttentionNotifier.REVOKED_TAG in shown)
    }
}
