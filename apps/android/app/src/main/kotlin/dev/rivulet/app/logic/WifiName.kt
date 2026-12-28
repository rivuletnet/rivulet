package dev.rivulet.app.logic

import dev.rivulet.app.model.WifiNameAccess
import dev.rivulet.control.NetworkIdentity
import dev.rivulet.control.NetworkKind

/** Reading Wi-Fi names for the kernel, which cannot on Android. */
object WifiName {
    /** What Android hides an SSID behind without location access. */
    private const val UNKNOWN = "<unknown ssid>"

    /** `"home-5g"` as `WifiInfo.getSSID` gives it, without its quotes; null when hidden or empty. */
    fun ssid(raw: String?): String? {
        val s = raw?.takeIf { it != UNKNOWN } ?: return null
        val plain = if (s.length >= 2 && s.startsWith('"') && s.endsWith('"')) s.substring(1, s.length - 1) else s
        return plain.ifEmpty { null }
    }

    /**
     * The name to report for [network], when there is one to report: it is Wi-Fi, the name was
     * read and the kernel does not have it already. A name that cannot be read is not
     * reported: in the background Android hides it from an app allowed only while in use, and
     * reporting nothing then would make the kernel forget the one it remembers.
     */
    fun report(network: NetworkIdentity?, ssid: String?): String? {
        if (network == null || network.kind != NetworkKind.Wifi) return null
        return ssid?.takeIf { it != network.wifiName }
    }

    /** What 显示 Wi-Fi 名称 does: with permission, nothing, or open the location settings while
     * it is off; without, ask while the system still shows the request (not asked yet, a
     * one-time grant expired, refused once), nothing once refused for good. */
    fun offer(granted: Boolean, refused: Boolean, locationOn: Boolean): WifiNameAccess.Offer? = when {
        granted -> if (locationOn) null else WifiNameAccess.Offer.TurnOnLocation
        refused -> null
        else -> WifiNameAccess.Offer.Ask
    }

    /** Whether an answer refused for good: denied, and the system would not ask again. Android
     * tells no other way; before the first request the rationale is false too, so only an
     * answer decides. */
    fun refused(granted: Boolean, canAskAgain: Boolean): Boolean = !granted && !canAskAgain
}
