package dev.rivulet.app.logic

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
                val reason = e["reason"].string ?: "未知原因"
                e["elapsed_ms"].long?.let { process = "应用查询 · ${owner ?: "未识别（$reason）"} · $it 毫秒" }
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
                    if (e["need"].string == "resolve") "要解析域名才能判断，解释到这里为止" else "要识别连接里的域名才能判断",
                )
            }
        }
        val pending = record["pending"].string
        if (pending != null) waits = rows.lastOrNull { it.result == Result.Pending }?.index
        // There is none until it has come to one, which the kernel says with a null.
        val decision = trace["decision"]
        if (trace.has("decision") && !decision.has("rule") && matched == null) {
            val row = decision["inferred"].string?.let {
                Row(null, "推导规则", Result.Matched, "使用目标的默认去向 $it")
            } ?: Row(null, "默认", Result.Matched, "没有规则命中，走默认出口")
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
        get() = matched?.why ?: rows.lastOrNull()?.let { if (it.result == Result.Pending) "${it.name}：${it.why}" else it.why }

    /** A connection no longer open is explained as if it were made now (the macOS App's
     * `nowGoes`): where that would send it, when it is not where its record says it went
     * (`现在会走 tokyo-naive`, `现在会被拦截`); null when they agree, when there is no verdict,
     * or for one still open, whose explanation is its own. */
    fun nowGoes(row: FlowRow, name: (String) -> String): String? {
        if (row.kind == FlowRow.Kind.Active) return null
        return when (val v = verdict) {
            is Verdict.Route -> if (row.kind == FlowRow.Kind.Ended && v.outbound == row.outbound) null else "现在会走 ${name(v.outbound)}"
            is Verdict.Reject -> if (row.kind == FlowRow.Kind.Rejected) null else "现在会被拦截"
            else -> null
        }
    }

    companion object {
        private fun JsonElement?.has(key: String) = this[key].let { it != null && it !is JsonNull }

        fun ruleName(index: Int, name: String?, raw: JsonElement?): String {
            if (!name.isNullOrEmpty()) return name
            raw["name"].string?.takeIf { it.isNotEmpty() }?.let { return it }
            return "规则 ${index + 1}"
        }

        private fun strings(v: JsonElement?): List<String> = when (v) {
            null, JsonNull -> emptyList()
            is JsonArray -> v.map { it.string ?: it.toString() }
            is JsonPrimitive -> listOf(v.string ?: v.content)
            else -> listOf(v.toString())
        }

        private fun short(list: List<String>, max: Int = 2) =
            if (list.size <= max) list.joinToString("、") else list.take(max).joinToString("、") + " 等 ${list.size} 个"

        /** Why a rule that matched did so, from its conditions and the destination. */
        fun matchedWhy(rule: JsonElement?, destination: String, mode: String?): String {
            if (rule == null) return "没有规则命中，走默认出口"
            val (host, port) = HostPort.split(destination)
            fun suffix(s: String): Boolean {
                val x = s.removePrefix(".")
                return host == x || host.endsWith(".$x")
            }
            strings(rule["domain_suffix"]).firstOrNull(::suffix)?.let { return "域名后缀 ${it.removePrefix(".")} 命中" }
            if (host in strings(rule["domain"])) return "域名 $host 命中"
            strings(rule["domain_keyword"]).firstOrNull { it in host }?.let { return "域名包含 $it" }
            if (rule.has("rule_set")) return "在规则集 ${short(strings(rule["rule_set"]))} 里"
            if (rule["ip_is_private"] == JsonPrimitive(true)) return "目标是私有地址"
            if (rule.has("ip_cidr")) return "目标在 ${short(strings(rule["ip_cidr"]))} 里"
            if (rule.has("mode")) return "当前模式是${Labels.mode(mode ?: strings(rule["mode"]).firstOrNull().orEmpty())}"
            if (rule.has("network")) return "网络是 ${short(strings(rule["network"]).map { it.uppercase() })}"
            if (rule.has("ip_protocol")) return "IP 协议是 ${short(strings(rule["ip_protocol"]).map { it.uppercase() })}"
            if (rule.has("inbound")) return "来自入站 ${short(strings(rule["inbound"]))}"
            if (rule.has("port") && port != null) return "端口 $port"
            return "条件全部满足"
        }

        /** Why a rule did not match, from the failed condition the kernel reports. */
        fun missedWhy(reason: String?, rule: JsonElement?): String {
            val r = rule ?: JsonObject(emptyMap())
            if (reason == "LAN target not specified") return "没有写明这个局域网目标"
            if (reason == "Tailscale target not specified") return "没有写明这个 Tailscale 目标"
            // A condition the rule does not have itself failed inside one of its rule sets.
            val own = reason == null || r.has(reason) || reason == "resolve_disabled" || reason == "disabled"
            if (!own && r.has("rule_set") && reason !in listOf("any", "all", "not", "candidates_disagree")) {
                return "不在规则集 ${short(strings(r["rule_set"]))} 里"
            }
            return when (reason) {
                "mode" -> "当前模式不是${short(strings(r["mode"]).map(Labels::mode))}"
                "network" -> "网络不是 ${short(strings(r["network"]).map { it.uppercase() })}"
                "ip_protocol" -> "IP 协议不是 ${short(strings(r["ip_protocol"]).map { it.uppercase() })}"
                "inbound" -> "不是从入站 ${short(strings(r["inbound"]))} 进来的"
                "port", "port_range" -> "端口不符"
                "source_port", "source_port_range" -> "来源端口不符"
                "domain" -> "域名不是 ${short(strings(r["domain"]))}"
                "domain_suffix" -> "域名后缀不是 ${short(strings(r["domain_suffix"]))}"
                "domain_keyword" -> "域名不包含 ${short(strings(r["domain_keyword"]))}"
                "domain_wildcard", "domain_regex" -> "域名不符合规则里的模式"
                "rule_set" -> "不在规则集 ${short(strings(r["rule_set"]))} 里"
                "ip_is_private" -> "目标不是私有地址"
                "ip_cidr" -> "目标不在 ${short(strings(r["ip_cidr"]))} 里"
                "source_ip_cidr", "source_ip_is_private" -> "来源地址不符"
                "resolve_disabled" -> "目标是域名且规则不解析，IP 条件不成立"
                "auth_user" -> "认证用户不符"
                "any", "all", "not" -> "组合条件不成立"
                "candidates_disagree" -> "同一地址对应的几个域名结论不一致"
                "disabled" -> "已停用"
                null -> "条件不成立"
                else -> "条件 $reason 不成立"
            }
        }

        /** `api.example.com 解析为 203.0.113.7（remote-dns，24 ms）`. */
        fun describeResolution(r: JsonElement): String {
            var how = strings(r["servers"]).joinToString("、")
            r["elapsed_ms"].double?.let { ms -> how += if (how.isEmpty()) "${ms.toLong()} ms" else "，${ms.toLong()} ms" }
            val result = r["result"]
            val addrs = result["addresses"].array
            val failed = result["failed"]
            val what = when {
                addrs != null -> "解析为 " + addrs.mapNotNull { it.string }.joinToString("、")
                result.has("failed") -> "解析失败（${failed.string ?: failed.toString()}）"
                else -> "解析后没有地址"
            }
            return "${r["name"].string.orEmpty()} $what${if (how.isEmpty()) "" else "（$how）"}"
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
