package dev.rivulet.app.vpn

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.system.NotificationChannels

/**
 * Starts the VPN again when the user left it running: after an update of the app, which ended it,
 * and after the phone starts, if "开机时启动" is on. Needs the VPN consent given earlier, and on HyperOS
 * the app's autostart permission. One the system keeps on is up or starting by then, and is left
 * alone. The system forgot the reminders of expiries, which are set again.
 */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_BOOT_COMPLETED && intent.action != Intent.ACTION_MY_PACKAGE_REPLACED) return
        val side = (context.applicationContext as RivuletApplication).side
        side.remindOfExpiries()
        val updated = intent.action == Intent.ACTION_MY_PACKAGE_REPLACED
        if (updated) NotificationChannels.clear(context, Notices.Channel.Update)
        if (updated || side.settings.startAtBoot) side.vpn.resume()
    }
}
