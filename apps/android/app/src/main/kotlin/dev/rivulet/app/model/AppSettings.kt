package dev.rivulet.app.model

import android.content.Context
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.TrafficRange
import dev.rivulet.app.logic.WashChoice
import dev.rivulet.control.RivuletJson

/** The pages' own preferences; what the VPN's process keeps is in `VpnSettings`. */
class AppSettings(context: Context) : Preferences(context, "settings") {
    init {
        // Whoever left the guide of an earlier version is done with it.
        if (!prefs.contains("guide_done") && prefs.getBoolean("onboarded", false)) prefs.edit().putBoolean("guide_done", true).apply()
    }

    /** The guide was left, at its end or for later: the app no longer opens with it. */
    var onboarded by pref("onboarded", false)

    /** The guide was gone through; until then the home page leads back to it. */
    var guideDone by pref("guide_done", false)

    /** The step the guide is at, by name; empty before it was ever shown. */
    var guideStep by pref("guide_step", "")

    /** The Tailscale endpoint being set up ([TailscaleSetup]), empty for none. */
    var tailscalePending by pref("tailscale_pending", "")

    /** HyperOS's 自启动 and battery policy, which no app can read: opened from here, and set as
     * the user says. */
    var autostartOpened by pref("autostart_opened", false)
    var autostartSet by pref("autostart_set", false)
    var batteryPolicyOpened by pref("battery_policy_opened", false)
    var batteryPolicySet by pref("battery_policy_set", false)

    /** The user refused notifications for good: only the system's settings allow them. */
    var notificationsRefused by pref("notifications_refused", false)

    /** Tell of files received from other devices; what the VPN's process tells of, it keeps. */
    var filesNotified by pref("files_notified", true)

    /** The user refused the location permission for good: the system shows no more requests. */
    var wifiNameRefused by pref("wifi_name_refused", false)

    /** The local network permission was asked for and answered: only a button asks again. */
    var localNetworkAsked by pref("local_network_asked", false)

    /** The user refused the local network permission for good: only the system's settings allow it. */
    var localNetworkRefused by pref("local_network_refused", false)

    /** The newer version that floated over the pages, or was opened: told once. */
    var updateTold by pref("update_told", "")

    /** The home chart's range, kept when the page or the app is left. */
    var trafficRange: TrafficRange
        get() = TrafficRange.entries.firstOrNull { it.name == trafficRangeName } ?: TrafficRange.Minute
        set(value) {
            trafficRangeName = value.name
        }
    private var trafficRangeName by pref("traffic_range", TrafficRange.Minute.name)

    /** The gradient behind the pages, only on this phone. */
    var wash: WashChoice
        get() = WashChoice.parse(washText) ?: WashChoice()
        set(value) {
            washText = value.toString()
        }
    private var washText by pref("wash", WashChoice().toString())

    /** Whether a node's tile says its protocol. */
    var nodeProtocols by pref("node_protocols", true)

    /** The apps, sites and outbounds kept at the top of the insight's choosers. */
    var pins: List<LinkPoint>
        get() = runCatching { RivuletJson.decodeFromString<List<LinkPoint>>(pinsText) }.getOrDefault(emptyList())
        set(value) {
            pinsText = RivuletJson.encodeToString(value)
        }
    private var pinsText by pref("insight_pins", "[]")
}
