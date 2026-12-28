package dev.rivulet.app.system

import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import androidx.core.app.NotificationCompat
import androidx.core.content.edit
import androidx.core.net.toUri
import dev.rivulet.app.MainActivity
import dev.rivulet.app.R
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.logic.Conclusions
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.model.ConclusionSink
import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionButton
import dev.rivulet.control.ConclusionEnded
import dev.rivulet.control.ConclusionEvidence
import dev.rivulet.control.ConclusionKind
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObject
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.ConclusionScope

/**
 * Notifications for the kernel's conclusions, posted by the VPN's process, which holds a
 * store's connection while the VPN runs. The kernel's level decides ([Conclusions.notifies]):
 * what needs the user is notified on its kind's channel, what tells why on one that is off until
 * the user turns it on. While the app is in use its own notices tell instead ([toldInApp]), and what
 * they told is not notified later. Each conclusion is one notification tagged with its key, so an
 * update replaces it without a sound and its end or a reconciliation removes it. The ones notified are remembered with
 * their start: the same conclusion never alerts twice, also after a restart; one the user swiped
 * away stays away. Quiet ones (told before and back again) are not posted.
 *
 * A reconciliation posts the ones not notified yet only when they began within the last minute
 * ([CATCH_UP_MS]), the same rule as the Mac: one that began during a short gap (events
 * overflowed and read again, the VPN just started) still alerts, and older ones show only in
 * the app.
 */
class AttentionNotifier(
    private val context: Context,
    private val networkName: (String) -> String? = { null },
    /** The app is in use and tells of what begins itself. */
    private val toldInApp: () -> Boolean = { false },
    private val clock: () -> Long = System::currentTimeMillis,
    /** What the user has turned on in the app. */
    private val on: (Notices.Channel) -> Boolean = Notices.Channel::onByDefault,
    /** Whether it was told while the VPN was off that this expiry of a subscription is near, or
     * that it has passed. */
    private val reminded: (String, Long, Boolean) -> Boolean = { _, _, _ -> false },
) : ConclusionSink {
    private val manager = context.getSystemService(NotificationManager::class.java)
    private val shown = context.getSharedPreferences("attention_notified", Context.MODE_PRIVATE)

    init {
        NotificationChannels.create(context)
    }

    override fun started(c: Conclusion) {
        if (!Conclusions.notifies(c, on) || notified(c)) return
        if (toldInApp() || expiryOf(c)?.let { (name, at) -> reminded(name, at, c.kind == ConclusionKind.SubscriptionExpired) } == true) remember(c) else post(c)
    }

    override fun updated(c: Conclusion) {
        // Replaced in place; setOnlyAlertOnce keeps it quiet. One that no longer notifies goes.
        if (!showing(c.key)) return
        if (Conclusions.notifies(c.copy(quiet = false), on)) post(c) else cancel(c.key)
    }

    override fun ended(e: ConclusionEnded) {
        cancel(e.key)
        shown.edit { remove(e.key) }
    }

    override fun reconcile(held: List<Conclusion>) {
        val keys = held.mapTo(mutableSetOf()) { it.key }
        for (n in manager.activeNotifications) {
            if (n.id == ATTENTION_ID && n.tag != null && !own(n.tag) && n.tag !in keys) cancel(n.tag)
        }
        val gone = shown.all.keys - keys
        if (gone.isNotEmpty()) shown.edit { gone.forEach(::remove) }
        val now = clock()
        for (c in held) {
            when {
                showing(c.key) -> updated(c)
                c.sinceMs + CATCH_UP_MS >= now -> started(c)
            }
        }
    }

    /** The VPN service's onRevoke: another VPN took over, or the system settings switched it off. */
    fun revoked() {
        show(REVOKED_TAG, Notices.revoked, clock())
    }

    /** The VPN runs again. */
    fun started() = cancel(REVOKED_TAG)

    /** The system blocked a connection to [address] for want of the local network permission. False
     * when the user has turned that off. */
    fun localNetworkBlocked(address: String): Boolean {
        val note = Notices.localNetwork(address)
        return toldInApp() && on(checkNotNull(note.channel)) || show(LOCAL_NETWORK_TAG, note, clock())
    }

    fun localNetworkAllowed() = cancel(LOCAL_NETWORK_TAG)

    /** The version [version] of the app is here, or waits to be downloaded: told without a sound. False
     * when the user has turned that off. */
    fun update(version: String): Boolean {
        NotificationChannels.createUpdate(context)
        return show(UPDATE_TAG, Notices.update(version), clock())
    }

    /** It is in place, or taken back. */
    fun noUpdate() = cancel(UPDATE_TAG)

    /** The VPN stopped, and the kernel with it: what it held no longer stands, but for a
     * subscription's expiry and a newer version of the app. The conclusions stay remembered, so the ones still holding when it
     * starts again do not alert again. */
    fun stopped() {
        for (n in manager.activeNotifications) if (n.id == ATTENTION_ID && n.tag != REVOKED_TAG && n.tag != UPDATE_TAG && EXPIRIES.none { n.tag?.startsWith("$it:") == true }) cancel(n.tag)
    }

    /** A subscription is about to expire, or did, while no kernel runs to say so: in its words, and
     * in the place of its own once it runs. False when the user has turned that off. */
    fun expiry(e: ExpiryReminders.Reminder): Boolean {
        val kind = if (e.passed) "subscription_expired" else "subscription_expiring"
        // The kernel's own keys.
        fun key(kind: String) = "$kind:${ConclusionObjectKind.Subscription.raw}:${e.name}"
        // That it is near is over.
        if (e.passed) cancel(key("subscription_expiring"))
        val c = Conclusion(
            args = mapOf("subscription" to e.name, "expire_ms" to "${e.expireMs}", "managed" to "${e.managed}"), buttons = listOf(ConclusionButton.OpenSubscription),
            evidence = ConclusionEvidence(count = 1, firstMs = e.atMs, lastMs = e.atMs), key = key(kind), kind = ConclusionKind.of(kind), level = ConclusionLevel.NeedsYou,
            `object` = ConclusionObject(kind = ConclusionObjectKind.Subscription, name = e.name), scope = ConclusionScope.Device, sinceMs = e.atMs, text = "conclusion.$kind",
        )
        return show(c.key, Notices.note(c), e.atMs)
    }

    /** The subscription whose expiry [c] is about, and when that is. */
    private fun expiryOf(c: Conclusion): Pair<String, Long>? =
        if (c.kind.raw in EXPIRIES) c.args?.get("expire_ms")?.toLongOrNull()?.let { (c.args?.get("subscription") ?: c.`object`.name) to it } else null

    private fun notified(c: Conclusion) = shown.getLong(c.key, -1) == c.sinceMs

    private fun showing(key: String) = manager.activeNotifications.any { it.id == ATTENTION_ID && it.tag == key }

    private fun post(c: Conclusion) {
        show(c.key, Notices.note(c, networkName), c.sinceMs)
        remember(c)
    }

    private fun remember(c: Conclusion) = shown.edit { putLong(c.key, c.sinceMs) }

    private fun own(tag: String) = tag in OWN

    /** False when the user has turned it off. */
    private fun show(tag: String, note: Notices.Note, sinceMs: Long): Boolean {
        val channel = checkNotNull(note.channel)
        if (!on(channel)) return false
        // Compat for setSilent: the framework builder has none.
        val builder = NotificationCompat.Builder(context, channel.id)
            .setSmallIcon(R.drawable.ic_stat_rivulet)
            .setContentTitle(note.title)
            .setContentIntent(note.target?.let { open(tag, it) } ?: home(tag))
            .setAutoCancel(true)
            .setOnlyAlertOnce(true)
            .setSilent(note.silent)
            .setWhen(sinceMs)
            .setShowWhen(true)
            .setCategory(if (channel.weight == Notices.Weight.High) Notification.CATEGORY_ERROR else Notification.CATEGORY_STATUS)
        note.body?.let { builder.setContentText(it) }
        note.buttons.forEachIndexed { i, b -> builder.addAction(0, b.label, intent(tag, i, b)) }
        runCatching { manager.notify(tag, ATTENTION_ID, builder.build()) }
        return true
    }

    private fun cancel(tag: String) = manager.cancel(tag, ATTENTION_ID)

    private fun intent(tag: String, index: Int, button: Notices.Button): PendingIntent = when (button) {
        is Notices.Button.Open -> open(tag, button.target)
        is Notices.Button.Browse -> PendingIntent.getActivity(
            context, 0,
            Intent(Intent.ACTION_VIEW, button.url.toUri()).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK).setIdentifier("$tag/$index/browse"),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        is Notices.Button.RetryManaged -> broadcast("$tag/$index/retry", ACTION_RETRY_MANAGED)
        is Notices.Button.TemporaryDirect -> broadcast("$tag/$index/direct", ACTION_TEMPORARY_DIRECT)
        is Notices.Button.StopAccess -> broadcast("$tag/$index/stop", ACTION_STOP_ACCESS) { putExtra(EXTRA_DEVICE, button.device) }
        Notices.Button.AllowLocalNetwork -> activity("$tag/allow") { putExtra(MainActivity.EXTRA_LOCAL_NETWORK, true) }
        Notices.Button.Reconnect -> activity("$tag/reconnect") { putExtra(MainActivity.EXTRA_START, true) }
    }

    private fun broadcast(identifier: String, action: String, extras: Intent.() -> Unit = {}): PendingIntent = PendingIntent.getBroadcast(
        context, 0,
        Intent(context, AttentionActions::class.java).setAction(action).setIdentifier(identifier).apply(extras),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    private fun open(tag: String, target: Notices.Target) =
        activity("$tag/open/${target.encode()}") { putExtra(MainActivity.EXTRA_OPEN, target.encode()) }

    private fun home(tag: String) = activity("$tag/home") {}

    /** The app, brought forward; the identifier keeps each notification's extras apart. */
    private fun activity(identifier: String, extras: Intent.() -> Unit): PendingIntent = PendingIntent.getActivity(
        context, 0,
        Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            .setIdentifier(identifier).apply(extras),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    companion object {
        /** Every conclusion's notification has this id; its tag is the conclusion's key. */
        const val ATTENTION_ID = 0x7b000
        const val REVOKED_TAG = "vpn_revoked"
        const val LOCAL_NETWORK_TAG = "local_network"
        const val UPDATE_TAG = "software_update"

        /** The kinds of a subscription's expiry: that goes on while no kernel runs. */
        private val EXPIRIES = setOf("subscription_expiring", "subscription_expired")

        /** The app's own, which the kernel's conclusions say nothing about. */
        private val OWN = setOf(REVOKED_TAG, LOCAL_NETWORK_TAG, UPDATE_TAG)
        const val ACTION_RETRY_MANAGED = "dev.rivulet.app.RETRY_MANAGED"
        const val ACTION_TEMPORARY_DIRECT = "dev.rivulet.app.TEMPORARY_DIRECT"
        const val ACTION_STOP_ACCESS = "dev.rivulet.app.STOP_ACCESS"
        const val EXTRA_DEVICE = "device"

        /** How recently a conclusion not notified yet began for a reconciliation to post it. */
        const val CATCH_UP_MS = 60_000L
    }
}

/** A notification's button that acts without opening the app. */
class AttentionActions : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val store = (context.applicationContext as RivuletApplication).side.store
        when (intent.action) {
            AttentionNotifier.ACTION_RETRY_MANAGED -> store.updateManaged()
            AttentionNotifier.ACTION_TEMPORARY_DIRECT -> store.captiveBypass()
            AttentionNotifier.ACTION_STOP_ACCESS -> intent.getStringExtra(AttentionNotifier.EXTRA_DEVICE)?.let(store::disallow)
        }
    }
}
