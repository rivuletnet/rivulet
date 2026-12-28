package dev.rivulet.app.model

import dev.rivulet.app.logic.Notices

/**
 * The permission to reach the local network (附近的设备), which Android 17 demands of this app
 * for every other app's connections too: they leave from the kernel's sockets. Asked for once,
 * when the user starts the VPN; refused, the VPN runs without it.
 */
interface LocalNetworkAccess {
    /** Shown while a connection was blocked for want of it; null otherwise. */
    val note: Notices.Note?

    /** The user wants to allow it: the system's request, or its settings once refused for good. */
    fun allow()
}
