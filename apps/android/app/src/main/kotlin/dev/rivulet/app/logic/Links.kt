package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.model.KernelStore
import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionKind
import dev.rivulet.control.FollowLeftOut
import dev.rivulet.control.FollowState
import dev.rivulet.control.FollowStatus
import dev.rivulet.control.LinkPath
import dev.rivulet.control.LinkPlatform
import dev.rivulet.control.LinkRole
import dev.rivulet.control.LinkState
import dev.rivulet.control.LinkedDevice
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RpcException
import dev.rivulet.control.TextTable
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/** What the pages about paired devices and followed configurations say. */
object Links {
    private const val CODE = "rivulet://pair?"

    /** The pairing code in [text], as pasted or scanned; null when it is something else. */
    fun code(text: String): String? = text.trim().takeIf { it.startsWith(CODE, ignoreCase = true) && it.none(Char::isWhitespace) }

    /** Whether typing on from [text] can make a pairing code; true for nothing typed. */
    fun beginsCode(text: String): Boolean = CODE.startsWith(text.trim(), ignoreCase = true)

    /** The name of the device that shows [code] (`n`). */
    fun codeDevice(code: String): String? = code.substringAfter('?', "").split('&').firstOrNull { it.startsWith("n=") }?.removePrefix("n=")
        // A `+` is itself here: the name is percent-encoded, not a form's.
        ?.let { runCatching { java.net.URLDecoder.decode(it.replace("+", "%2B"), "UTF-8") }.getOrNull() }?.takeIf { it.isNotBlank() }

    /** What a pasted text that is no pairing code is. */
    val notACode: String get() = Phrase.reason(ReasonCode.LinkCodeInvalid.raw)

    /** What went wrong between this phone and another device, and what to do about it. */
    data class Problem(val text: String, val next: String? = null) {
        /** Both, where there is one place for them. */
        val whole: String get() = listOfNotNull(text, next).joinToString("\n")
    }

    /** How a device stands: connected and how, or looking at this phone ([viewing]), or since when
     * it is not connected. */
    fun line(d: LinkedDevice, nowMs: Long, viewing: Boolean = false): String {
        if (d.state == LinkState.Connected) return ReasonText.join(if (viewing) TextTable.message.getValue("link_viewing") else tr(S.connected), path(d.via))
        val key = "link_state.${d.state.raw}"
        // A computer has no VPN to turn off: its kernel stops.
        val word = "$key/computer".takeIf { d.platform != LinkPlatform.Ios && d.platform != LinkPlatform.Android }?.let(TextTable.word::get) ?: TextTable.word[key]
        return word?.let { TextTable.fill(it, mapOf("ago" to Format.ago(d.lastSeenMs ?: d.pairedAtMs, nowMs))) } ?: "—"
    }

    /** Whether the device [id] looks at this phone now; one that stopped is told of for a while. */
    fun viewing(held: List<Conclusion>, id: String): Boolean =
        held.any { it.kind == ConclusionKind.DeviceViewing && it.args?.get("device") == id && it.args?.get("looked_ms") == null }

    /** What [c] says where there is room for two lines: that this phone is looked at, or was, and
     * under it by whom. */
    fun viewed(c: Conclusion): Pair<String, String> {
        val args = c.args.orEmpty()
        val variant = ConclusionText.key(c.kind.raw, c.text).removePrefix(c.kind.raw)
        val by = if (args["viewer"] == null) args["name"].orEmpty() else TextTable.fill(TextTable.message.getValue("link_viewing_by"), args)
        return (TextTable.message["link_viewing_here$variant"] ?: TextTable.message.getValue("link_viewing_here")) to by
    }

    /** The mark of a device that lets this phone look at it; null for one that does not. */
    fun letsLook(d: LinkedDevice): String? = if (d.letsLook == true && d.state != LinkState.Removed) TextTable.message.getValue("link_may_look") else null

    fun path(p: LinkPath?): String? = when (p) {
        LinkPath.Lan -> TextTable.word.getValue("link_path.lan")
        LinkPath.Tailnet -> "Tailscale"
        else -> null
    }

    /** Why a device cannot be reached; null while it can, or when nothing is wrong. */
    fun problem(d: LinkedDevice): Problem? {
        val code = when (d.state) {
            LinkState.Asleep -> ReasonCode.LinkDeviceAsleep
            LinkState.Stopped -> ReasonCode.LinkDeviceStopped
            // What may be wrong with a phone is no guess to make about a computer.
            LinkState.Lost -> if (d.role == LinkRole.Host) ReasonCode.LinkHostUnreachable else ReasonCode.LinkDeviceLost
            LinkState.Removed -> ReasonCode.LinkRemoved
            else -> return null
        }
        return problem(code, code.raw, buildMap {
            put("device", JsonPrimitive(d.name))
            put("platform", JsonPrimitive(d.platform.raw))
            put("role", JsonPrimitive(d.role.raw))
            d.lastSeenMs?.let { put("last_seen_ms", JsonPrimitive(it)) }
            d.via?.let { put("link_path", JsonPrimitive(it.raw)) }
        })
    }

    /** Why a call about another device failed. */
    fun problem(e: Throwable): Problem = Problem(KernelStore.message(e), (e as? RpcException)?.error?.let { r -> ReasonText.next(r) })

    private fun problem(code: ReasonCode?, error: String, params: Map<String, JsonElement>?) =
        Problem(ReasonText.text(code, params, error), code?.let { ReasonText.next(it, params.orEmpty()) })

    /** Why the newest version is not in use; null while it is. */
    fun problem(f: FollowStatus): Problem? = if (f.state == FollowState.Current) null else f.problem?.let { problem(it.code, it.error, it.params) } ?: Phrase.reason(
        when (f.state) {
            FollowState.Waiting -> ReasonCode.FollowPending.raw
            else -> "rpc.unreachable"
        },
    ).takeIf { f.state == FollowState.Waiting || f.state == FollowState.Unreachable }?.let(::Problem)

    /** Whether the version in use may go on without anybody doing anything: up to date, or the
     * other device is only away. */
    fun quiet(s: FollowState): Boolean = s == FollowState.Current || s == FollowState.Unreachable

    /** `书房的 Mac · 日常`, the configuration there only when it is called something else here. */
    fun source(device: String?, profile: String, name: String): String = ReasonText.join(device, profile.takeIf { it != name || device == null })

    /** `跟随 · 书房的 Mac`: whose it is. */
    fun followed(device: String?): String = listOfNotNull(tr(S.follow), device).joinToString(" · ")

    /** Why something added here is not in effect. */
    fun leftOut(l: FollowLeftOut): String {
        val phrase = TextTable.word["left_out.${l.cause.raw}"] ?: return l.cause.raw
        return TextTable.fill(phrase, l.group?.let { mapOf("group" to it) }.orEmpty())
    }
}
