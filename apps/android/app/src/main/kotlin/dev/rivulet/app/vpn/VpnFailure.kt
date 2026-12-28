package dev.rivulet.app.vpn

import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.said
import dev.rivulet.embed.EmbedException

/** Why the VPN did not start: what happened and what to do about it, in the iPhone's words where
 * the cause is the same, and what the system or the kernel said, behind the ⓘ. */
class VpnFailure(message: String, val detail: String? = null) : Exception(message) {
    val said: String get() = message!!

    companion object {
        /** The user did not let the app add its VPN when the system asked. */
        const val NOT_ALLOWED = "没有允许添加 VPN，请重试并同意"
        const val NO_CONFIGURATION = "还没有配置，请先导入一份"
        const val BAD_CONFIGURATION = "这份配置用不了，请换一份，或在「配置」里修改"
        const val APP_REMOVED = "有应用刚被卸载，请重新启动 VPN"
        const val IN_BACKGROUND = "系统不允许在后台启动，请打开 Rivulet 再启动"

        /** The VPN's process did not answer the pages. */
        const val SILENT = "VPN 没有响应，请重试。多次失败时请重启手机。"

        /** It was switched on, and the kernel did not answer. */
        const val UNANSWERED = "启动后没有响应，请停止后重新启动。多次失败时请重启手机。"

        fun of(e: Exception): VpnFailure = when (e) {
            is VpnFailure -> e
            is EmbedException.Config -> VpnFailure(BAD_CONFIGURATION, e.message)
            is EmbedException.Refused -> VpnFailure(BAD_CONFIGURATION, e.said()?.let(KernelStore::message) ?: e.message)
            else -> VpnFailure("VPN 启动失败，请重试。多次失败时请重启手机。", e.message ?: e.toString())
        }
    }
}
