package dev.rivulet.app.vpn

import android.content.Context
import android.util.Xml
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.model.Preferences
import java.io.File
import org.xmlpull.v1.XmlPullParser

/** What the VPN's process keeps; the pages see it in [VpnState] and change it over [IVpnLink]. */
class VpnSettings(context: Context) : Preferences(moved(context), FILE) {
    /** Start the VPN when the phone starts, if it was running when the phone went off. */
    var startAtBoot by pref(START_AT_BOOT, true)

    /** Show the speed in the notification; otherwise only that it runs. */
    var speedInNotification by pref(SPEED, true)

    /** The switch is among the system's quick settings. */
    var tileAdded by pref(TILE_ADDED, false)

    /** The notifications turned off in the app, by their channels. */
    val notificationsOff: Set<String> get() = off.split(' ').filterTo(mutableSetOf(), String::isNotEmpty)
    private var off by pref(NOTIFICATIONS_OFF, if (prefs.getBoolean(TELLS_WHY, false)) "" else Notices.Channel.TellsWhy.id)

    fun notifies(c: Notices.Channel): Boolean = c.id !in notificationsOff

    /** The user left the VPN running: at boot and after an update it is started again. */
    var wantRunning by pref(WANT_RUNNING, false)

    /** When the VPN last came up, Unix ms. */
    var upMs by pref(UP, 0L)

    /** [upMs] of the run whose unexpected end the user was told of. */
    var lostUpMs by pref(LOST_UP, 0L)

    /** The missing local network permission was notified: once, until it is allowed. */
    var localNetworkNotified by pref(LOCAL_NETWORK_NOTIFIED, false)

    /** The version of the app that was notified, or came while the pages were there to tell of it. */
    var updateNotified by pref(UPDATE_NOTIFIED, "")

    fun set(setting: String, on: Boolean) {
        when (setting) {
            START_AT_BOOT -> startAtBoot = on
            SPEED -> speedInNotification = on
            TILE_ADDED -> tileAdded = on
            // A notification, by its channel.
            else -> off = (if (on) notificationsOff - setting else notificationsOff + setting).joinToString(" ")
        }
    }

    companion object {
        const val START_AT_BOOT = "start_at_boot"
        const val SPEED = "speed_in_notification"
        const val TILE_ADDED = "tile_added"
        private const val NOTIFICATIONS_OFF = "notifications_off"

        /** Up to 0.1.0 what tells why was switched in the app. */
        private const val TELLS_WHY = "tells_why_notifications"
        private const val WANT_RUNNING = "want_running"
        private const val UP = "up_ms"
        private const val LOST_UP = "lost_up_ms"
        private const val LOCAL_NETWORK_NOTIFIED = "local_network_notified"
        private const val UPDATE_NOTIFIED = "update_notified"
        private const val FILE = "vpn"
        private const val MOVED = "moved"

        /** Up to 0.1.0 the app was one process with one file. Its values are taken over once. That
         * file is the pages' now, so it is only read here, as text: opening it as preferences can
         * put an older copy in its place while the pages write it. */
        private fun moved(context: Context): Context {
            val prefs = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)
            if (prefs.getBoolean(MOVED, false)) return context
            val old = File(context.dataDir, "shared_prefs/settings.xml")
            // The copy is there while the file is being written.
            val values = listOf(File("${old.path}.bak"), old).firstNotNullOfOrNull { f -> runCatching { read(f) }.getOrNull() }.orEmpty()
            prefs.edit().apply {
                for (key in listOf(START_AT_BOOT, SPEED, TILE_ADDED, TELLS_WHY, WANT_RUNNING, LOCAL_NETWORK_NOTIFIED)) values[key]?.let { putBoolean(key, it.toBoolean()) }
                for (key in listOf(UP, LOST_UP)) values[key]?.toLongOrNull()?.let { putLong(key, it) }
                putBoolean(MOVED, true)
            }.commit()
            return context
        }

        private fun read(file: File): Map<String, String> = file.inputStream().use { input ->
            val xml = Xml.newPullParser().apply { setInput(input, null) }
            buildMap {
                while (xml.next() != XmlPullParser.END_DOCUMENT) {
                    if (xml.eventType != XmlPullParser.START_TAG) continue
                    val value = xml.getAttributeValue(null, "value") ?: continue
                    put(xml.getAttributeValue(null, "name") ?: continue, value)
                }
            }
        }
    }
}
