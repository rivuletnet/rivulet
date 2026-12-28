package dev.rivulet.app.vpn

import dev.rivulet.app.logic.AppScope
import kotlinx.serialization.Serializable

/** What the pages know of the VPN's process beyond what the kernel tells over its socket. */
@Serializable
data class VpnState(
    val phase: Phase = Phase.Stopped,
    /** When the VPN was last switched on, Unix ms. */
    val since: Long? = null,
    /** When it ended though nobody stopped it, and it did not come back. */
    val lostMs: Long? = null,
    val blocked: Blocked? = null,
    val startAtBoot: Boolean = true,
    val speedInNotification: Boolean = true,
    /** The switch is among the system's quick settings. */
    val tileAdded: Boolean = false,
    /** The notifications turned off in the app, by their channels. */
    val notificationsOff: Set<String> = emptySet(),
    /** It runs as the system's always-on VPN, which only the running service is told. */
    val alwaysOn: Boolean = false,
) {
    @Serializable
    sealed interface Phase {
        @Serializable
        data object Stopped : Phase

        @Serializable
        data object Starting : Phase

        @Serializable
        data object Stopping : Phase

        /** [apps] is the list the interface was built with; null without an interface. */
        @Serializable
        data class Running(val socket: String, val apps: AppScope?, val startedMs: Long) : Phase {
            val vpn: Boolean get() = apps != null
        }

        /** [message] says it to the user; [detail] is what the kernel or the system said. */
        @Serializable
        data class Failed(val message: String, val detail: String? = null) : Phase
    }

    /** The address the system last kept from the kernel for want of the local network permission. */
    @Serializable
    data class Blocked(val address: String, val sinceMs: Long)
}
