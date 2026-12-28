package dev.rivulet.app.system

import android.annotation.SuppressLint
import android.app.NotificationManager
import android.content.ActivityNotFoundException
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings

/**
 * Keeping the VPN alive in the background. Stock Android only asks to leave battery
 * optimization; Xiaomi's HyperOS (and MIUI before it) also stops apps that are not
 * allowed to start themselves and limits them by a battery policy, so the guide sends
 * the user to those two pages too. Every page has a fallback, since their names change
 * between versions.
 */
object Background {
    /** Xiaomi, Redmi and POCO phones run HyperOS or MIUI. */
    val isXiaomi: Boolean
        get() = listOf(Build.MANUFACTURER, Build.BRAND).any { it.equals("xiaomi", true) || it.equals("redmi", true) || it.equals("poco", true) }

    fun ignoringBatteryOptimizations(context: Context): Boolean =
        context.getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(context.packageName)

    /** The system dialog that exempts the app from battery optimization. */
    @SuppressLint("BatteryLife")
    fun batteryOptimization(context: Context): List<Intent> = listOf(
        Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:${context.packageName}")),
        Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS),
        appDetails(context),
    )

    /** HyperOS: 自启动管理. */
    fun autostart(context: Context): List<Intent> = listOf(
        Intent().setComponent(ComponentName("com.miui.securitycenter", "com.miui.permcenter.autostart.AutoStartManagementActivity")),
        Intent("miui.intent.action.OP_AUTO_START").addCategory(Intent.CATEGORY_DEFAULT),
        appDetails(context),
    )

    /** HyperOS: the app's battery policy (省电策略), where "无限制" is chosen. */
    fun batteryPolicy(context: Context): List<Intent> {
        val label = context.applicationInfo.loadLabel(context.packageManager).toString()
        return listOf(
            Intent().setComponent(ComponentName("com.miui.powerkeeper", "com.miui.powerkeeper.ui.HiddenAppsConfigActivity"))
                .putExtra("package_name", context.packageName).putExtra("package_label", label),
            Intent("miui.intent.action.HIDDEN_APPS_CONFIG_ACTIVITY")
                .putExtra("package_name", context.packageName).putExtra("package_label", label),
            appDetails(context),
        )
    }

    /** The system's VPN page, from which "始终开启的 VPN" is reached: each maker puts it elsewhere. */
    fun vpnSettings(): List<Intent> = listOf(Intent(Settings.ACTION_VPN_SETTINGS))

    /** One notification channel of the app's; with its group turned off, all of them, as only there
     * the group is turned on. */
    fun notificationChannel(context: Context, id: String): List<Intent> {
        val channel = context.getSystemService(NotificationManager::class.java).getNotificationChannel(id)
        val own = Intent(Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName).putExtra(Settings.EXTRA_CHANNEL_ID, id)
        return listOfNotNull(own.takeIf { channel != null && !NotificationChannels.groupOff(context, channel) }) + notificationSettings(context)
    }

    /** All notifications of the app. */
    fun notificationSettings(context: Context): List<Intent> = listOf(
        Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName),
        appDetails(context),
    )

    fun appDetails(context: Context): Intent =
        Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:${context.packageName}"))

    /** Opens the first of [intents] the system can show; false when none. */
    fun open(context: Context, intents: List<Intent>): Boolean {
        for (intent in intents) {
            try {
                context.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                return true
            } catch (_: ActivityNotFoundException) {
            } catch (_: SecurityException) {
            }
        }
        return false
    }
}
