package dev.rivulet.app.vpn

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.said
import dev.rivulet.embed.EmbedException

/** Why the VPN did not start: what happened and what to do about it, in the iPhone's words where
 * the cause is the same, and what the system or the kernel said, behind the ⓘ. */
class VpnFailure(message: String, val detail: String? = null) : Exception(message) {
    val said: String get() = message!!

    companion object {
        /** The user did not let the app add its VPN when the system asked. */
        val NOT_ALLOWED: String get() = tr(S.try_again_and_allow_the_vpn_connection)
        val NO_CONFIGURATION: String get() = tr(S.import_a_configuration_first)
        val BAD_CONFIGURATION: String get() = tr(S.choose_another_configuration_or_edit_this_one)
        val APP_REMOVED: String get() = tr(S.an_app_was_just_uninstalled_restart_the)
        val IN_BACKGROUND: String get() = tr(S.background_start_is_blocked_open_rivulet_and)

        /** The VPN's process did not answer the pages. */
        val SILENT: String get() = tr(S.vpn_isn_t_responding_retry_then_restart)

        /** It was switched on, and the kernel did not answer. */
        val UNANSWERED: String get() = tr(S.no_response_after_startup_stop_and_start)

        fun of(e: Exception): VpnFailure = when (e) {
            is VpnFailure -> e
            is EmbedException.Config -> VpnFailure(BAD_CONFIGURATION, e.message)
            is EmbedException.Refused -> VpnFailure(BAD_CONFIGURATION, e.said()?.let(KernelStore::message) ?: e.message)
            else -> VpnFailure(tr(S.vpn_failed_to_start_retry_then_restart), e.message ?: e.toString())
        }
    }
}
