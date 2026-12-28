package dev.rivulet.app.system

import android.app.AlarmManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import androidx.core.content.edit
import dev.rivulet.app.RivuletApplication
import dev.rivulet.control.RivuletJson
import kotlinx.serialization.Serializable

/**
 * Reminds of a subscription's expiry while the VPN is off, when no kernel tells of it. The kernel
 * says when the subscriptions end as it starts and before it stops; one alarm of the system's,
 * which is late rather than wakes the phone, waits for the next of them. That an expiry is near and
 * that it has passed are each told once, by the kernel or here ([told]).
 */
class ExpiryReminders(private val context: Context, private val clock: () -> Long = System::currentTimeMillis) {
    /** When the subscription [name] ends, and how long before the kernel says that it soon does;
     * [managed] is the provider the whole configuration follows. */
    @Serializable
    data class Expiry(val name: String, val expireMs: Long, val aheadMs: Long? = null, val managed: Boolean = false)

    /** That the expiry of [name] at [expireMs] is near, or that it has [passed], to be told at [atMs]. */
    @Serializable
    data class Reminder(val name: String, val expireMs: Long, val passed: Boolean, val atMs: Long, val managed: Boolean = false)

    @Serializable
    private data class Kept(val ahead: List<Reminder> = emptyList(), val told: List<Reminder> = emptyList())

    private val file = context.getSharedPreferences("expiry_reminders", Context.MODE_PRIVATE)
    private var kept: Kept
        get() = file.getString("kept", null)?.let { runCatching { RivuletJson.decodeFromString(Kept.serializer(), it) }.getOrNull() } ?: Kept()
        set(value) = file.edit { putString("kept", RivuletJson.encodeToString(Kept.serializer(), value)) }

    /** What the kernel says now. One that is near already it tells of itself. */
    fun plan(expiries: List<Expiry>) {
        val now = clock()
        val ahead = expiries.flatMap { e ->
            listOfNotNull(
                e.aheadMs?.let { Reminder(e.name, e.expireMs, passed = false, e.expireMs - it, e.managed) },
                Reminder(e.name, e.expireMs, passed = true, e.expireMs, e.managed),
            )
        }
        kept = Kept(ahead.filter { it.atMs > now }, kept.told.filter { it.expireMs + KEPT_MS > now })
        setAlarm()
    }

    /** The alarm went off, or the phone started, which forgets alarms: gives [tell] each one whose
     * time has come, and waits for the next. One that is near and one that has passed since are
     * one thing to tell. [tell] is false when a kernel runs, which tells of it itself. */
    fun due(tell: (Reminder) -> Boolean) {
        val (come, ahead) = kept.ahead.partition { it.atMs <= clock() }
        val last = come.filter { r -> r.passed || come.none { it.passed && it.name == r.name && it.expireMs == r.expireMs } }
        kept = Kept(ahead, kept.told + last.filter(tell))
        setAlarm()
    }

    /** Whether it was told here that this expiry of the subscription is near, or that it [passed]. */
    fun told(name: String, expireMs: Long, passed: Boolean): Boolean = kept.told.any { it.name == name && it.expireMs == expireMs && it.passed == passed }

    private fun setAlarm() {
        val alarms = context.getSystemService(AlarmManager::class.java)
        val next = kept.ahead.minOfOrNull { it.atMs } ?: return alarms.cancel(alarm)
        alarms.set(AlarmManager.RTC, next, alarm)
    }

    private val alarm: PendingIntent
        get() = PendingIntent.getBroadcast(context, 0, Intent(context, ExpiryAlarm::class.java), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)

    private companion object {
        /** How long what was told is remembered. */
        const val KEPT_MS = 366L * 86_400_000
    }
}

/** The time of a reminder has come. */
class ExpiryAlarm : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = (context.applicationContext as RivuletApplication).side.remindOfExpiries()
}
