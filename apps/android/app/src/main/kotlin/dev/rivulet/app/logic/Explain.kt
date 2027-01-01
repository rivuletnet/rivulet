package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.Explain
import dev.rivulet.control.array
import dev.rivulet.control.double
import dev.rivulet.control.get
import dev.rivulet.control.long
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * Turns a `route.explain` record (an open JSON object in the schema) into rows a person can
 * read: each rule consulted, whether it matched and why, and where the flow goes. The same
 * reading as the panel (`explain.ts`) and the macOS App.
 */
class Explanation(record: JsonElement, rules: List<JsonElement>) {
    enum class Result { Matched, Missed, Skipped, Pending }

    data class Row(
        /** Zero-based user rule index, absent for inference or final. */
        val index: Int?,
        val name: String,
        val result: Result,
        val why: String,
    )

    sealed interface Verdict {
        data class Route(val outbound: String, val chain: List<String>) : Verdict

        data class Reject(val drop: Boolean) : Verdict

        data class Pending(val need: String) : Verdict

        data class Error(val message: String) : Verdict
    }

    val destination: String = record["destination"].string.orEmpty()
    val rows = mutableListOf<Row>()
    var verdict: Verdict? = null
        private set
    var matched: Row? = null
        private set

    /** The rule that needs more than the destination says, where the explanation ends: whether it
     * matches is not known, and no rule is the one that matched. */
    var waits: Int? = null
        private set

    /** Where a rule goes to have a say in this: before the one that takes it, or that may. Null when
     * no rule of the user's does. */
    val takenAt: Int? get() = waits ?: matched?.index

    /** No rule matched: it goes where the rest go. */
    var usedDefault = false
        private set
    var resolution: String? = null
        private set
    var process: String? = null
        private set

    init {
        val mode = record["mode"].string
        val trace = record["trace"]
        for (e in trace["events"].array.orEmpty()) {
            if (e["event"].string == "process") {
                val identity = e["identity"]
                val owner = identity["package"].string ?: identity["path"].string ?: identity["name"].string
                val reason = e["reason"].string ?: tr(S.unknown_reason)
                e["elapsed_ms"].long?.let { process = tr(S.app_lookup_ms, owner ?: tr(S.unrecognized, reason), it) }
            }
            val i = e["rule"].long?.toInt() ?: continue
            val raw = rules.getOrNull(i)
            when (e["event"].string) {
                "rule" -> {
                    val result = when (e["result"].string) {
                        "matched" -> Result.Matched
                        "skipped" -> Result.Skipped
                        else -> Result.Missed
                    }
                    val row = Row(
                        i, ruleName(i, e["name"].string, raw), result,
                        if (result == Result.Matched) matchedWhy(raw, destination, mode) else missedWhy(e["reason"].string, raw),
                    )
                    // Looked up, a rule is told of twice: that it had to be, and what came of it.
                    if (rows.lastOrNull()?.let { it.result == Result.Pending && it.index == i } == true) rows.removeAt(rows.lastIndex)
                    rows += row
                    if (result == Result.Matched) matched = row
                }
                "requested" -> rows += Row(
                    i, ruleName(i, null, raw), Result.Pending,
                    if (e["need"].string == "resolve") tr(S.a_dns_lookup_is_needed_to_continue) else tr(S.the_domain_must_be_detected_in_the),
                )
            }
        }
        val pending = record["pending"].string
        if (pending != null) waits = rows.lastOrNull { it.result == Result.Pending }?.index
        // There is none until it has come to one, which the kernel says with a null.
        val decision = trace["decision"]
        if (trace.has("decision") && !decision.has("rule") && matched == null) {
            val row = decision["inferred"].string?.let {
                Row(null, tr(S.inferred_rule), Result.Matched, tr(S.using_the_destination_s_default_route, it))
            } ?: Row(null, tr(S.default_label), Result.Matched, tr(S.no_rule_matched_using_the_default_outbound))
            rows += row
            matched = row
            usedDefault = decision["inferred"].string == null
        }
        val route = record["route"]
        val outbound = route["outbound"].string
        val error = route["error"].string
        verdict = when {
            outbound != null -> Verdict.Route(outbound, route["chain"].array.orEmpty().mapNotNull { it.string })
            error != null -> Verdict.Error(error)
            decision["action"].has("reject") -> Verdict.Reject(decision["action"]["reject"].string == "drop")
            pending != null -> Verdict.Pending(pending)
            else -> null
        }
        record["resolution"]?.takeIf { it !is JsonNull }?.let { resolution = describeResolution(it) }
    }

    /** Why it goes as it does, or, when no rule is known to match, what the last one looked at was. */
    val reason: String?
        get() = matched?.why ?: rows.lastOrNull()?.let { if (it.result == Result.Pending) "${it.name}${Format.colon}${it.why}" else it.why }

    /** A connection no longer open is explained as if it were made now (the macOS App's
     * `nowGoes`): where that would send it, when it is not where its record says it went
     * (`现在会走 tokyo-naive`, `现在会被拦截`); null when they agree, when there is no verdict,
     * or for one still open, whose explanation is its own. */
    fun nowGoes(row: FlowRow, name: (String) -> String): String? {
        if (row.kind == FlowRow.Kind.Active) return null
        return when (val v = verdict) {
            is Verdict.Route -> if (row.kind == FlowRow.Kind.Ended && v.outbound == row.outbound) null else tr(S.would_use_now, name(v.outbound))
            is Verdict.Reject -> if (row.kind == FlowRow.Kind.Rejected) null else tr(S.would_be_blocked_now)
            else -> null
        }
    }

    companion object {
        private fun JsonElement?.has(key: String) = this[key].let { it != null && it !is JsonNull }

        fun ruleName(index: Int, name: String?, raw: JsonElement?): String {
            if (!name.isNullOrEmpty()) return name
            raw["name"].string?.takeIf { it.isNotEmpty() }?.let { return it }
            return tr(S.rule, index + 1)
        }

        private fun strings(v: JsonElement?): List<String> = when (v) {
            null, JsonNull -> emptyList()
            is JsonArray -> v.map { it.string ?: it.toString() }
            is JsonPrimitive -> listOf(v.string ?: v.content)
            else -> listOf(v.toString())
        }

        private fun short(list: List<String>, max: Int = 2) =
            if (list.size <= max) list.joinToString(Format.listSeparator) else list.take(max).joinToString(Format.listSeparator) + tr(S.and_others_total, list.size)

        /** Why a rule that matched did so, from its conditions and the destination. */
        fun matchedWhy(rule: JsonElement?, destination: String, mode: String?): String {
            if (rule == null) return tr(S.no_rule_matched_using_the_default_outbound)
            val (host, port) = HostPort.split(destination)
            fun suffix(s: String): Boolean {
                val x = s.removePrefix(".")
                return host == x || host.endsWith(".$x")
            }
            strings(rule["domain_suffix"]).firstOrNull(::suffix)?.let { return tr(S.domain_suffix_matched, it.removePrefix(".")) }
            if (host in strings(rule["domain"])) return tr(S.domain_matched, host)
            strings(rule["domain_keyword"]).firstOrNull { it in host }?.let { return tr(S.domain_contains, it) }
            if (rule.has("rule_set")) return tr(S.in_rule_set, short(strings(rule["rule_set"])))
            if (rule["ip_is_private"] == JsonPrimitive(true)) return tr(S.destination_is_a_private_address)
            if (rule.has("ip_cidr")) return tr(S.destination_is_in, short(strings(rule["ip_cidr"])))
            if (rule.has("mode")) return tr(S.current_mode_is, Labels.mode(mode ?: strings(rule["mode"]).firstOrNull().orEmpty()))
            if (rule.has("network")) return tr(S.network_is, short(strings(rule["network"]).map { it.uppercase() }))
            if (rule.has("ip_protocol")) return tr(S.ip_protocol_is, short(strings(rule["ip_protocol"]).map { it.uppercase() }))
            if (rule.has("inbound")) return tr(S.from_inbound, short(strings(rule["inbound"])))
            if (rule.has("port") && port != null) return tr(S.port_value, port)
            return tr(S.all_conditions_met)
        }

        /** Why a rule did not match, from the failed condition the kernel reports. */
        fun missedWhy(reason: String?, rule: JsonElement?): String {
            val r = rule ?: JsonObject(emptyMap())
            if (reason == "LAN target not specified") return tr(S.this_lan_destination_isn_t_specified)
            if (reason == "Tailscale target not specified") return tr(S.this_tailscale_destination_isn_t_specified)
            // A condition the rule does not have itself failed inside one of its rule sets.
            val own = reason == null || r.has(reason) || reason == "resolve_disabled" || reason == "disabled"
            if (!own && r.has("rule_set") && reason !in listOf("any", "all", "not", "candidates_disagree")) {
                return tr(S.not_in_rule_set, short(strings(r["rule_set"])))
            }
            return when (reason) {
                "mode" -> tr(S.current_mode_isn_t, short(strings(r["mode"]).map(Labels::mode)))
                "network" -> tr(S.network_isn_t, short(strings(r["network"]).map { it.uppercase() }))
                "ip_protocol" -> tr(S.ip_protocol_isn_t, short(strings(r["ip_protocol"]).map { it.uppercase() }))
                "inbound" -> tr(S.not_from_inbound, short(strings(r["inbound"])))
                "port", "port_range" -> tr(S.port_mismatch)
                "source_port", "source_port_range" -> tr(S.source_port_mismatch)
                "domain" -> tr(S.domain_isn_t, short(strings(r["domain"])))
                "domain_suffix" -> tr(S.domain_suffix_isn_t, short(strings(r["domain_suffix"])))
                "domain_keyword" -> tr(S.domain_doesn_t_contain, short(strings(r["domain_keyword"])))
                "domain_wildcard", "domain_regex" -> tr(S.domain_doesn_t_match_the_rule_pattern)
                "rule_set" -> tr(S.not_in_rule_set, short(strings(r["rule_set"])))
                "ip_is_private" -> tr(S.destination_isn_t_a_private_address)
                "ip_cidr" -> tr(S.destination_isn_t_in, short(strings(r["ip_cidr"])))
                "source_ip_cidr", "source_ip_is_private" -> tr(S.source_address_mismatch)
                "resolve_disabled" -> tr(S.the_rule_skips_dns_for_this_domain)
                "auth_user" -> tr(S.authenticated_user_mismatch)
                "any", "all", "not" -> tr(S.combined_condition_failed)
                "candidates_disagree" -> tr(S.domains_sharing_this_address_gave_different_results)
                "disabled" -> tr(S.disabled_status)
                null -> tr(S.condition_failed)
                else -> tr(S.failed_condition_number, reason)
            }
        }

        /** `api.example.com 解析为 203.0.113.7（remote-dns，24 ms）`. */
        fun describeResolution(r: JsonElement): String {
            var how = strings(r["servers"]).joinToString(Format.listSeparator)
            r["elapsed_ms"].double?.let { ms -> how += if (how.isEmpty()) "${ms.toLong()} ${Format.millis}" else "${Format.comma}${ms.toLong()} ${Format.millis}" }
            val result = r["result"]
            val addrs = result["addresses"].array
            val failed = result["failed"]
            val what = when {
                addrs != null -> tr(S.resolved_to) + addrs.mapNotNull { it.string }.joinToString(Format.listSeparator)
                result.has("failed") -> tr(S.lookup_failed_reason, failed.string ?: failed.toString())
                else -> tr(S.lookup_returned_no_addresses)
            }
            return "${r["name"].string.orEmpty()} $what${if (how.isEmpty()) "" else Format.parenthesized(how)}"
        }
    }
}

/** What to ask the kernel to have a connection's route explained: a live one by id (its sniffed
 * name and inbound included), others by destination, as a hypothetical connection. */
val FlowRow.question: Explain
    get() = if (kind == FlowRow.Kind.Active) {
        Explain(variant = Explain.Variant.FlowId(id))
    } else {
        Explain(
            variant = Explain.Variant.Destination(domain?.let { "$it:${port ?: "443"}" } ?: destination),
            inbound = inbound.ifEmpty { null }, network = network,
        )
    }
