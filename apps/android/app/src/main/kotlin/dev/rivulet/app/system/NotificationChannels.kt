package dev.rivulet.app.system

import android.app.NotificationChannel
import android.app.NotificationChannelGroup
import android.app.NotificationManager
import android.content.Context
import dev.rivulet.app.logic.Notices

/**
 * The system's side of the notifications the user turns on and off in the app. The app's own switches
 * are kept by the process that posts what is under them; a channel is the system's, and once the user
 * has turned it off there, only the user can turn it on again.
 */
object NotificationChannels {
    /** The one of earlier versions for what tells why, which was off until the user turned it on in
     * the system's settings: an app cannot do that later. */
    internal const val TELLS_WHY_BEFORE = "attention_tells_why"

    /** The one of earlier versions for received files, which had a sound. */
    internal const val LOUD_FILES = "taildrop"
    private val retired = listOf("attention_diagnosis", "attention_login")

    private fun manager(context: Context) = context.getSystemService(NotificationManager::class.java)

    /** Creates them in their groups, once; a channel's importance and sound are the user's after that,
     * and only its name follows an update. Either process may come first. */
    fun create(context: Context) {
        val manager = manager(context)
        manager.createNotificationChannelGroups(Notices.Group.entries.map { NotificationChannelGroup(it.id, it.label) })
        manager.createNotificationChannels(
            Notices.Channel.entries.filter { it != Notices.Channel.Update }.map { c ->
                val before = when (c) {
                    // Turned off there once, it stays so.
                    Notices.Channel.Files -> manager.getNotificationChannel(LOUD_FILES)?.importance?.takeIf { it == NotificationManager.IMPORTANCE_NONE }
                    Notices.Channel.TellsWhy -> manager.getNotificationChannel(TELLS_WHY_BEFORE)?.importance?.takeIf { it != NotificationManager.IMPORTANCE_NONE }
                    else -> null
                }
                NotificationChannel(c.id, c.label, before ?: importance(c)).apply { group = c.group.id }
            },
        )
        (retired + LOUD_FILES).forEach(manager::deleteNotificationChannel)
    }

    /** The one of updates, once there is one to tell of: a build without a source of them never has it. */
    fun createUpdate(context: Context) {
        val c = Notices.Channel.Update
        manager(context).createNotificationChannel(NotificationChannel(c.id, c.label, importance(c)).apply { group = c.group.id })
    }

    private fun importance(c: Notices.Channel) = when (c.weight) {
        Notices.Weight.High -> NotificationManager.IMPORTANCE_HIGH
        Notices.Weight.Plain -> NotificationManager.IMPORTANCE_DEFAULT
        Notices.Weight.Silent -> NotificationManager.IMPORTANCE_LOW
    }

    /** Whether an earlier version told of what tells why, which its channel said; null when that was
     * taken over before, or there was none. */
    fun takeOver(context: Context): Boolean? {
        val before = manager(context).getNotificationChannel(TELLS_WHY_BEFORE) ?: return null
        manager(context).deleteNotificationChannel(TELLS_WHY_BEFORE)
        return before.importance != NotificationManager.IMPORTANCE_NONE
    }

    /** Whether the system lets the channel [id] through: neither it nor its group is turned off. */
    fun open(context: Context, id: String): Boolean {
        val channel = manager(context).getNotificationChannel(id) ?: return true
        return channel.importance != NotificationManager.IMPORTANCE_NONE && !groupOff(context, channel)
    }

    internal fun groupOff(context: Context, channel: NotificationChannel): Boolean =
        channel.group?.let { manager(context).getNotificationChannelGroup(it) }?.isBlocked == true

    /** Takes away what [c] shows, whichever process posted it. */
    fun clear(context: Context, c: Notices.Channel) {
        for (n in manager(context).activeNotifications) if (n.notification.channelId == c.id) manager(context).cancel(n.tag, n.id)
    }
}
