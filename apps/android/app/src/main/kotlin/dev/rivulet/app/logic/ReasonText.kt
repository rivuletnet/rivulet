package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.ConfigDiagnostic
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RpcError
import dev.rivulet.control.TextTable
import java.util.Locale
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.longOrNull

/**
 * The words for the kernel's reason codes (`crates/core/src/reason.rs`): the text table's
 * phrase for the code (`apps/text.toml`, family `reason`) filled from its params. The values
 * the table asks the client to work out ([derived]) are worked out here; a code this version
 * does not know, or none from an older kernel, shows the kernel's English message.
 */
object ReasonText {
    /** The phrase for [code], or [message] when there is no code or it is unknown here. */
    fun text(code: ReasonCode?, params: Map<String, JsonElement>?, message: String): String =
        code?.let { phrase(it, params.orEmpty()) } ?: message

    /** The kernel's English for a detail, when it says more than what is shown. */
    fun help(code: ReasonCode?, params: Map<String, JsonElement>?, message: String): String? =
        message.takeIf { it.isNotEmpty() && it != text(code, params, message) }

    /** What a failed call says; a wrong configuration names the first thing wrong with it. */
    fun of(error: RpcError): String {
        val said = text(error.reasonCode, error.params, error.message)
        return wrong(error)?.let { "$said${Format.colon}${text(it.code, it.params, it.message)}" } ?: said
    }

    /** The kernel's English for a failed call, when it says more than what is shown. */
    fun help(error: RpcError): String? = (wrong(error)?.message ?: error.message).takeIf { it.isNotEmpty() && it != of(error) }

    private fun wrong(error: RpcError): ConfigDiagnostic? {
        if (error.reasonCode != ReasonCode.RpcInvalidConfig) return null
        return diagnostics(error).firstOrNull()
    }

    /** What is wrong with a configuration a call was refused for, one by one. */
    fun diagnostics(error: RpcError): List<ConfigDiagnostic> = ((error.data as? JsonObject)?.get("diagnostics") as? JsonArray).orEmpty()
        .mapNotNull { runCatching { RivuletJson.decodeFromJsonElement(ConfigDiagnostic.serializer(), it) }.getOrNull() }

    /** A code's params read leniently: a missing or mistyped one is null, and the phrase leaves
     * that part out. */
    class Params(private val values: Map<String, JsonElement>) {
        fun string(key: String): String? {
            val v = values[key] as? JsonPrimitive ?: return null
            if (v is JsonNull) return null
            return v.content.takeIf { it.isNotEmpty() }
        }

        /** A list of strings joined with `、`; null when empty. */
        fun list(key: String): String? =
            ((values[key] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.takeIf { p -> p.isString }?.content } ?: emptyList())
                .takeIf { it.isNotEmpty() }?.joinToString(Format.listSeparator)

        fun int(key: String): Long? = (values[key] as? JsonPrimitive)?.let { it.longOrNull ?: it.content.toDoubleOrNull()?.toLong() }

        fun bool(key: String): Boolean? = (values[key] as? JsonPrimitive)?.takeIf { !it.isString }?.content?.toBooleanStrictOrNull()

        val names: Set<String> get() = values.keys
    }

    /** What to do about a failed call; null when there is nothing to say. */
    fun next(error: RpcError): String? = error.reasonCode?.let { next(it, error.params.orEmpty()) }

    /** The table's phrase for what to do about [code] (family `next`), filled from [params]; null
     * when it has none. */
    fun next(code: ReasonCode, params: Map<String, JsonElement>): String? {
        val p = Params(params)
        val kind = p.string("platform")?.let { if (it == "ios" || it == "android") "phone" else "computer" }
        val phrase = listOfNotNull(kind, p.string("role")).firstNotNullOfOrNull { TextTable.next["${code.raw}/$it"] } ?: TextTable.next[code.raw] ?: return null
        return TextTable.fill(phrase, args(code.raw, p, params))
    }

    /** [text] as one word of a shell command, quoted when it has to be. */
    fun shellWord(text: String): String {
        val plain = text.isNotEmpty() && !text.startsWith("-") && text.all { it.isLetterOrDigit() || it in "/._-" }
        return if (plain) text else "'${text.replace("'", "'\\''")}'"
    }

    /** Joins the parts that are present with ` · `. */
    fun join(vararg parts: String?): String = parts.filterNotNull().filter { it.isNotEmpty() }.joinToString(" · ")

    /** The table's phrase for [code] filled from [params]; null only for a code the table does
     * not have. */
    fun phrase(code: ReasonCode, params: Map<String, JsonElement>): String? {
        val p = Params(params)
        val value = code.raw
        val variant = variant(value, p)?.let { "$value/$it" }?.takeIf { it in TextTable.reason }
        val phrase = TextTable.reason[variant ?: value] ?: return null
        return TextTable.fill(phrase, args(value, p, params))
    }

    /** Which wording of a code its params ask for. */
    private fun variant(value: String, p: Params): String? = when (value) {
        "config.tun_address" -> "no_route_table".takeIf { p.bool("route_table_visible") == false }
        "route.mtu_clamped" -> "observation".takeIf { p.int("observation") != null }
        "dns.system_resolver_unavailable" -> p.string("cause")
        "dns.rejected" -> p.string("method")
        "link.device_stopped", "link.device_lost" -> "computer".takeIf { p.string("platform") !in setOf(null, "ios", "android") }
        "flow.relay_failed" -> "unknown".takeIf { p.string("io_kind") == null }
        "download.status", "latency.status" -> "unknown".takeIf { p.int("status") == null }
        else -> null
    }

    /** Every param as text, then the values the table asks the client for. */
    private fun args(value: String, p: Params, params: Map<String, JsonElement>): Map<String, String> {
        val out = HashMap<String, String>()
        for (name in p.names) (p.string(name) ?: p.list(name))?.let { out[name] = it }
        p.int("timeout_ms")?.let { out["timeout"] = timeout(it) }
        p.int("elapsed_ms")?.let { out["elapsed"] = "$it ${Format.millis}" }
        p.int("last_seen_ms")?.let { out["seen"] = "${ConclusionText.day(it)} ${Format.clock(it).take(5)}" }
        p.int("last_seen_ms")?.let { out["ago"] = Format.ago(it, System.currentTimeMillis()) }
        p.string("here")?.let { out["here_word"] = shellWord(it) }
        p.int("limit_bytes")?.let { out["size_limit"] = Format.bytes(it.toDouble()) }
        p.int("rule")?.let { out["rule_number"] = "${it + 1}" }
        out["rule"] = rule(p)
        val running = p.int("running_handover_version")
        val new = p.int("new_handover_version")
        if (running != null && new != null) out["versions"] = "$running → $new"
        p.int("line")?.let { line -> out["at"] = p.int("column")?.let { "$line:$it" } ?: "$line" }
        listOf("peer", "side", "io_kind", "link_path").forEach { w -> p.string(w)?.let { out[w] = word(w, it) } }
        p.string("action")?.let { out["action"] = word("family_action", it) }
        p.string("stage")?.let {
            out["stage"] = when (value) {
                "diagnose.probe_timeout" -> word("probe_stage", it)
                "latency.timeout" -> word("latency_stage", it)
                else -> it
            }
        }
        (params["scopes"] as? JsonObject)?.let { scopes ->
            out["scopes"] = scopes.toSortedMap().map { (domain, values) ->
                val servers = (values as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.content }?.joinToString(Format.listSeparator).orEmpty()
                "${if (domain == ".") tr(S.default_domain) else domain} → $servers"
            }.joinToString(Format.comma)
        }
        return out
    }

    /** `5 s`, `1.5 s`, `800 ms`. */
    fun timeout(ms: Long): String = when {
        ms < 1000 -> "$ms ${Format.millis}"
        ms % 1000 == 0L -> "${ms / 1000} ${Format.second}"
        else -> String.format(dev.rivulet.app.Language.locale, "%.1f ${Format.second}", ms / 1000.0)
    }

    /** `#4 ads`, `#4`, or the rule's name; `默认` for the fallback. */
    private fun rule(p: Params): String {
        val i = p.int("rule") ?: return p.string("rule_name") ?: tr(S.default_label)
        return "#${i + 1}" + (p.string("rule_name")?.let { " $it" } ?: "")
    }

    /** The table's word for a value that fills `{prefix}`; the value itself when it has none. */
    fun word(prefix: String, value: String): String = TextTable.word["$prefix.$value"] ?: value
}
