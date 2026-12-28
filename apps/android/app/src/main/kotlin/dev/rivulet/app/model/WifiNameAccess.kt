package dev.rivulet.app.model

/**
 * Whether 显示 Wi-Fi 名称 is in a network's menu, and what picking it does. The app asks for
 * location permission only there and when a rule is to match on the Wi-Fi name, never at
 * launch, and while the system still lets it ask:
 * not asked yet, a one-time grant expired, refused once. Granted, the item is gone, unless
 * the system's location is off, when it opens the location settings; refused for good, it
 * is gone too.
 */
interface WifiNameAccess {
    /** What picking the item does now; null when it is not offered. */
    val offer: Offer?

    /** Refused for good: only the system's settings for the app allow it now. */
    val refused: Boolean

    enum class Offer {
        /** Ask for location permission. */
        Ask,

        /** Open the system's location settings. */
        TurnOnLocation,
    }

    /** The user answered the permission request; [canAskAgain] is whether the system would
     * show it again (`shouldShowRequestPermissionRationale`). */
    fun answered(canAskAgain: Boolean)

    /** Something outside the app may have changed: the permission, the location switch. */
    fun recheck()
}
