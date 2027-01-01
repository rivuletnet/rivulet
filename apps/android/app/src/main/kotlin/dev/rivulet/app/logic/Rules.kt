package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.FindingLevel
import dev.rivulet.control.HistoryRule
import dev.rivulet.control.Overlay
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RuleFinding
import dev.rivulet.control.RuleSetErrorKind
import dev.rivulet.control.RuleSetFallback
import dev.rivulet.control.RuleSetResult
import dev.rivulet.control.RuleSetStatus
import dev.rivulet.control.RuleSetType
import dev.rivulet.control.TextTable
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.string
import java.text.NumberFormat
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** A comment above or below rules that stand together, written where it shows. */
data class RuleNoting(
    val side: Side,
    /** The seam it is in: the rule under it, or the number of rules at the end. */
    val at: Int,
    /** The rules it is about, by what they are. */
    val rules: List<Int>,
    /** These stand together only once it is saved. */
    val parts: Boolean,
    val was: String,
    val text: String = was,
    val error: String? = null,
) {
    enum class Side { Above, Below }

    val written: String get() = text.trim()
    val changed: Boolean get() = written != was.trim()
}

/**
 * Route rules as the rules page shows them: conditions in words, where each rule in effect comes
 * from, and how a rule set is doing. The same reading as the panel and the macOS App.
 */
object RuleText {
    /** A word of the rules page: `rule.<key>`. */
    fun ui(key: String, vararg args: Pair<String, String>): String = Phrase.message("rule.$key", *args)

    /** Whether what was found means the rule never matches; the other findings only say that it
     * matches less than it may look. */
    fun neverMatches(f: RuleFinding): Boolean = f.level != FindingLevel.Hint

    /** `被第 2 条「example sites」挡住`. */
    fun finding(f: RuleFinding): String {
        if (!neverMatches(f)) return "只对直接用 IP 访问的连接有效"
        val by = f.shadowedBy ?: return "不会命中"
        return "被第 ${by + 1} 条${f.shadowedByName?.let { "「$it」" }.orEmpty()}挡住"
    }

    enum class Kind { Text, Bool, Port, Network, NetworkType, Ref }

    data class Field(val key: String, val label: String, val kind: Kind)

    /** Condition fields and their names, in the order the field menu lists them. */
    val fields = listOf(
        Field("domain_suffix", "域名后缀", Kind.Text), Field("domain", tr(S.domain), Kind.Text), Field("domain_keyword", "域名关键字", Kind.Text),
        Field("domain_wildcard", "域名通配", Kind.Text), Field("domain_regex", "域名正则", Kind.Text), Field("rule_set", Phrase.kind("rule_set"), Kind.Ref),
        Field("ip_cidr", "IP 段", Kind.Text), Field("ip_is_private", "私有地址", Kind.Bool), Field("port", tr(S.port), Kind.Port),
        Field("port_range", "端口范围", Kind.Text), Field("network", tr(S.protocol), Kind.Network), Field("ip_protocol", "IP 协议", Kind.Text),
        Field("process_name", "进程名", Kind.Text), Field("process_path", "进程路径", Kind.Text), Field("package_name", Phrase.kind("app"), Kind.Text),
        Field("protocol", "应用协议", Kind.Text), Field("inbound", "入站", Kind.Ref), Field("mode", tr(S.mode), Kind.Ref),
        Field("network_type", "网络类型", Kind.NetworkType), Field("wifi_ssid", "Wi-Fi 名称", Kind.Text), Field("preferred_by", "组件认领", Kind.Ref),
        Field("source_ip_cidr", "来源 IP 段", Kind.Text), Field("source_ip_is_private", "来源是私有地址", Kind.Bool),
        Field("source_port", "来源端口", Kind.Port), Field("source_port_range", "来源端口范围", Kind.Text), Field("auth_user", "认证用户", Kind.Text),
    )
    private val index = fields.withIndex().associate { it.value.key to it.index }

    fun field(key: String): Field? = index[key]?.let(fields::get)

    /** What a rule in the history is about: its name, else what its telling condition holds. */
    fun brief(r: HistoryRule): String {
        r.name?.takeIf(String::isNotEmpty)?.let { return it.removePrefix(Reroute.PREFIX) }
        val key = r.field
        val values = r.values.orEmpty()
        if (key == null || values.isEmpty()) return Phrase.message("history_rule_some")
        // A domain, an app or a rule set says itself what it is.
        val plain = key.startsWith("domain") || key in listOf("rule_set", "ip_cidr", "process_name", "process_path", "package_name")
        return (if (plain) "" else "${field(key)?.label ?: key} ") + values.joinToString("、") + if (r.count > values.size) tr(S.and_others_total, r.count) else ""
    }

    /** Rule fields that are not conditions. */
    val ruleFields = setOf("name", "disabled", "resolve", "action", "to", "method")

    data class Row(val negate: Boolean, val field: String, val values: List<String>)

    fun values(v: JsonElement): List<String> = if (v is JsonArray) v.map(JsonText::plain) else listOf(JsonText.plain(v))

    private fun single(v: JsonElement): Pair<String, JsonElement>? {
        val o = v as? JsonObject ?: return null
        if (o.size != 1) return null
        val (k, value) = o.entries.first()
        return if (k in listOf("any", "all", "not")) null else k to value
    }

    /** The rule's conditions as rows, and the condition keys rows cannot show. */
    fun rows(rule: JsonElement): Pair<List<Row>, List<String>> {
        val o = rule as? JsonObject ?: return emptyList<Row>() to emptyList()
        val rows = mutableListOf<Row>()
        val extra = mutableListOf<String>()
        for (k in o.keys.sortedWith(compareBy({ index[it] ?: 99 }, { it }))) {
            val v = o.getValue(k)
            if (k in ruleFields) continue
            if (k == "not") {
                val one = single(v)
                val any = (v as? JsonObject)?.takeIf { it.size == 1 }?.get("any").array
                when {
                    one != null -> rows += Row(true, one.first, values(one.second))
                    any != null && any.all { single(it) != null } -> any.forEach { c -> single(c)!!.let { rows += Row(true, it.first, values(it.second)) } }
                    else -> extra += k
                }
                continue
            }
            if (index[k] == null) {
                extra += k
                continue
            }
            rows += Row(false, k, values(v))
        }
        return rows to extra
    }

    /** The conditions of a rule that asks for any one of them and for nothing else, a condition
     * each; null for any other. */
    fun alternatives(rule: JsonElement): List<Row>? = listed(rule, "any")

    /** The same of one that lists what must hold together, each about something else. */
    fun together(rule: JsonElement): List<Row>? =
        listed(rule, "all")?.takeIf { rows -> rows.filter { !it.negate }.let { yes -> yes.distinctBy { it.field }.size == yes.size } }

    private fun listed(rule: JsonElement, key: String): List<Row>? {
        val o = rule as? JsonObject ?: return null
        val list = o[key].array?.takeIf { it.isNotEmpty() } ?: return null
        if (o.keys.any { it != key && it !in ruleFields }) return null
        fun known(v: JsonElement) = single(v)?.takeIf { it.first in index }
        val rows = list.mapNotNull { part ->
            known(part)?.let { Row(false, it.first, values(it.second)) }
                ?: (part as? JsonObject)?.takeIf { it.size == 1 }?.get("not")?.let(::known)?.let { Row(true, it.first, values(it.second)) }
        }
        return rows.takeIf { it.size == list.size }
    }

    /** What the kernel can tell a connection to be, the likeliest wanted first. */
    val protocols = listOf("quic", "bittorrent", "http", "tls", "dns", "stun")
    val networks = listOf("udp", "tcp", "icmp")

    /** Fields whose values say themselves what they are. */
    private val plain = setOf("network", "protocol")

    /** A value of a field as people read it: modes, protocols and kinds of network by their names. */
    fun shown(field: String, value: String): String = when (field) {
        "mode" -> Labels.mode(value)
        "network" -> when (value) { "tcp" -> "TCP"; "udp" -> "UDP"; "icmp" -> "ICMP"; else -> value }
        "protocol" -> if (value in protocols) TextTable.word.getValue("protocol.$value") else value
        "network_type" -> RuleNetwork.kind(value)
        else -> value
    }

    fun rowText(row: Row): String {
        val f = field(row.field)
        val label = f?.label ?: row.field
        if (f?.kind == Kind.Bool) return if (row.values.firstOrNull() == "false") "非$label" else label
        val values = row.values.joinToString("、") { shown(row.field, it) }
        return if (row.field in plain) values else "$label $values"
    }

    /** One line for a rule's conditions: `域名后缀 claude.ai`, `UDP，端口 443`, `所有连接`. */
    fun conditions(rule: JsonElement): String {
        val (rows, extra) = rows(rule)
        val parts = rows.filter { !it.negate }.map(::rowText).toMutableList()
        val negative = rows.filter { it.negate }
        if (negative.isNotEmpty()) parts += "不含" + negative.joinToString("、", transform = ::rowText)
        parts += extra.map { combo(it, rule[it]) }
        return if (parts.isEmpty()) tr(S.all_connections) else parts.joinToString("，")
    }

    /** A rule's name, else its conditions; with its number when [index] is given. */
    fun title(rule: JsonElement, index: Int? = null): String {
        rule["name"].string?.takeIf { it.isNotEmpty() }?.let { return it }
        val conditions = tokens(rule).joinToString(" · ")
        return index?.let { "规则 ${it + 1} · $conditions" } ?: conditions
    }

    /** The conditions as short tokens for chips: `域名后缀 example.com`, `UDP`, `端口 ≠ 53`; a
     * package as [appName] calls it. */
    fun tokens(rule: JsonElement, maxValues: Int = 2, appName: (String) -> String = { it }): List<String> {
        val (rows, extra) = rows(rule)
        fun values(row: Row): String {
            val list = if (row.field == "package_name") row.values.map(appName) else row.values.map { shown(row.field, it) }
            return if (list.size <= maxValues) list.joinToString("、") else list.take(maxValues).joinToString("、") + tr(S.and_others_total, list.size)
        }
        fun token(row: Row): String {
            val f = field(row.field)
            return when {
                f?.kind == Kind.Bool -> if ((row.values.firstOrNull() != "false") != row.negate) f.label else "非${f.label}"
                row.field in plain -> row.values.joinToString("、") { shown(row.field, it) }.let { if (row.negate) "≠ $it" else it }
                else -> "${f?.label ?: row.field} ${if (row.negate) "≠ " else ""}${values(row)}"
            }
        }
        alternatives(rule)?.let { return listOf(it.joinToString(" 或 ", transform = ::token)) }
        return (rows.map(::token) + extra.map { combo(it, rule[it]) }).ifEmpty { listOf(tr(S.all_connections)) }
    }

    /** The rule sets a rule asks for. */
    fun ruleSets(rule: JsonElement): List<String> =
        (rows(rule).first + alternatives(rule).orEmpty()).filter { it.field == "rule_set" && !it.negate }.flatMap { it.values }

    /** The grey line under a rule: what it asks for when its name is over it, else what is written
     * beside it, else what its rule sets are. */
    fun second(rule: JsonElement, comment: String?, sets: List<RuleSetStatus>, appName: (String) -> String = { it }): String? {
        if (!rule["name"].string.isNullOrEmpty()) return tokens(rule, appName = appName).joinToString(" · ")
        comment?.lineSequence()?.map(String::trim)?.firstOrNull(String::isNotEmpty)?.let { return it }
        val names = ruleSets(rule)
        return RuleSetText.kind(sets.filter { it.name in names })
    }

    /** A combined condition in a few words: `任一：私有地址、IP 段 10.0.0.0/8`, `同时：UDP、端口 443`,
     * `不满足：…`; the first two parts, then how many more. */
    fun combo(key: String, value: JsonElement?): String {
        val parts = if (value is JsonArray) value.map(::conditions) else listOfNotNull(value).map(::conditions)
        val shown = parts.take(2).joinToString("、") + if (parts.size > 2) " 等 ${parts.size} 项" else ""
        return when (key) {
            "any" -> "任一：$shown"
            "all" -> "同时：$shown"
            "not" -> "不满足：$shown"
            else -> if (shown.isEmpty()) key else "$key：$shown"
        }
    }

    /** Where the rule sends a connection: the outbound, `拦截` or `丢弃`. */
    fun target(rule: JsonElement): String {
        if (isReject(rule)) return if (rule["method"].string == "drop") tr(S.drop) else tr(S.block)
        return rule["to"].string ?: "—"
    }

    fun isReject(rule: JsonElement): Boolean = rule["action"].string == "reject"

    /** What the search field holds as a destination: `example.com` → `example.com:443`; null for
     * text that is not a host (it filters the list instead). */
    fun destination(text: String): String? {
        var t = text.trim()
        if (t.isEmpty() || ' ' in t) return null
        val http = t.lowercase().startsWith("http://")
        t.indexOf("://").takeIf { it >= 0 }?.let { t = t.substring(it + 3) }
        t.indexOf('/').takeIf { it >= 0 }?.let { t = t.substring(0, it) }
        val (host, port) = HostPort.split(t)
        val isName = Regex("^[A-Za-z0-9-]+(\\.[A-Za-z0-9-]+)+$").matches(host)
        val isV4 = Regex("^\\d+\\.\\d+\\.\\d+\\.\\d+$").matches(host)
        if (!isName && !isV4 && ':' !in host) return null
        // A name needs a letter somewhere to be more than a version number.
        if (isName && !isV4 && host.all { it.isDigit() || it == '.' }) return null
        val p = port ?: if (http) "80" else "443"
        return if (':' in host) "[$host]:$p" else "$host:$p"
    }
}

/** A rule in effect and where it comes from. */
data class RuleOrigin(
    /** Position in the effective `rules`. */
    val index: Int,
    val rule: JsonElement,
    /** Position in the file's `rules`, if the file has this rule. */
    val fileIndex: Int?,
    /** The temporary modification that put it there. */
    val overlay: Overlay?,
) {
    val name: String? get() = rule["name"].string
    val disabled: Boolean get() = rule["disabled"] == JsonPrimitive(true)

    companion object {
        /** Where each rule in effect comes from: the newest temporary modification that inserted or
         * replaced exactly this rule, else the file's rule it equals (in order). */
        fun list(effective: JsonElement, file: JsonElement, overlays: List<Overlay>): List<RuleOrigin> {
            fun rules(c: JsonElement) = c["rules"].array.orEmpty()
            val fileKeys = rules(file).map(JsonText::canonical)
            val byOverlay = overlays.map { o ->
                o to o.ops.array.orEmpty().filter {
                    (it["op"].string == "insert_rule" || it["op"].string == "replace_rule") && it["section"].string == "rules"
                }.mapNotNull { it["value"] }.map(JsonText::canonical)
            }
            var next = 0
            return rules(effective).mapIndexed { i, rule ->
                val key = JsonText.canonical(rule)
                val from = byOverlay.lastOrNull { key in it.second }
                if (from != null) return@mapIndexed RuleOrigin(i, rule, null, from.first)
                var at: Int? = null
                if (next < fileKeys.size) {
                    val found = fileKeys.subList(next, fileKeys.size).indexOf(key)
                    if (found >= 0) {
                        at = next + found
                        next = at + 1
                    }
                }
                RuleOrigin(i, rule, at, null)
            }
        }
    }
}

/** How a rule set is doing, in words. */
object RuleSetText {
    enum class Tone { Ok, Danger, Muted }

    data class View(
        /** `本地` or `远程`. */
        val kind: String,
        val entries: String,
        /** The last change or check, and how it went, in full. */
        val status: String,
        val tone: Tone,
        /** When it is checked next (remote only). */
        val next: String?,
        /** The status in a few words for a row: `更新失败：连不上`. */
        val short: String = status,
        /** What it runs on meanwhile, for a failure. */
        val detail: String? = null,
    )

    fun category(c: RuleSetErrorKind): String = when (c) {
        RuleSetErrorKind.Timeout -> Phrase.timeout
        RuleSetErrorKind.Address -> Phrase.reason("download.address")
        RuleSetErrorKind.Connect -> Phrase.reason("download.connect")
        RuleSetErrorKind.Tls -> Phrase.reason("download.tls")
        RuleSetErrorKind.Http -> Phrase.reason("download.http")
        RuleSetErrorKind.Status -> Phrase.reason("download.status/unknown")
        RuleSetErrorKind.Redirect -> "重定向"
        RuleSetErrorKind.TooLarge -> Phrase.bare(Phrase.reason("download.too_large"))
        RuleSetErrorKind.InvalidContent -> Phrase.reason("rule_set.invalid_content")
        RuleSetErrorKind.Read -> Phrase.reason("resource.read")
        RuleSetErrorKind.Cache -> "缓存出错"
        is RuleSetErrorKind.Unknown -> c.raw
    }

    fun fallback(f: RuleSetFallback): String = when (f) {
        RuleSetFallback.Cached -> "继续使用缓存的版本"
        RuleSetFallback.Previous -> "继续使用上次加载的内容"
        RuleSetFallback.Empty -> "规则集暂时是空的"
        is RuleSetFallback.Unknown -> f.raw
    }

    /** A failed download in full: the phrase of its reason, else its kind or what its text says. */
    fun failure(code: ReasonCode?, params: Map<String, JsonElement>?, category: RuleSetErrorKind?, error: String?): String =
        code?.let { ReasonText.phrase(it, params.orEmpty()) } ?: shortError(error, category)

    /** [failure] without the status in brackets and without what to do about it, which the phrase
     * says after a dot. */
    fun briefly(failure: String): String = failure.substringBefore("（").substringBefore(" · ")

    /** Whether the address is what to look at after a failure for [code]. */
    fun blamesAddress(code: ReasonCode?): Boolean = when (code) {
        ReasonCode.DownloadAddress, ReasonCode.DownloadDns, ReasonCode.DownloadCertificate, ReasonCode.DownloadRefused, ReasonCode.DownloadNotFound -> true
        else -> false
    }

    /** A download error in a few words, from its kind when known, else from its text. */
    fun shortError(error: String?, kind: RuleSetErrorKind? = null): String {
        if (kind != null) return category(kind)
        val e = error.orEmpty().lowercase()
        val guesses = listOf(
            "timed out" to Phrase.timeout, "timeout" to Phrase.timeout, "invalid content" to Phrase.reason("rule_set.invalid_content"), "too large" to Phrase.bare(Phrase.reason("download.too_large")),
            "redirect" to "重定向", "certificate" to Phrase.reason("download.tls"), "tls" to Phrase.reason("download.tls"), "status" to Phrase.reason("download.status/unknown"),
            "connect" to Phrase.reason("download.connect"), "refused" to Phrase.reason("download.connect"), "resolve" to Phrase.reason("download.address"), "dns" to Phrase.reason("download.address"),
            "address" to Phrase.reason("download.address"), "http" to Phrase.reason("download.http"), "cache" to "缓存出错", "read" to Phrase.reason("resource.read"),
        )
        guesses.firstOrNull { it.first in e }?.let { return it.second }
        if (error.isNullOrEmpty()) return "原因不明"
        return if (error.length <= 16) error else error.take(16) + "…"
    }

    private fun domains(r: RuleSetStatus) = r.items?.run { domain + domainSuffix + domainKeyword + domainRegex } ?: 0

    private fun ips(r: RuleSetStatus) = r.items?.run { ipCidr + sourceIpCidr } ?: 0

    /** What rule sets are: `远程 · 域名`, `本地 · IP`, `远程 · 域名和 IP`; null for none. */
    fun kind(sets: List<RuleSetStatus>): String? {
        if (sets.isEmpty()) return null
        val local = sets.any { it.type == RuleSetType.Local }
        val origin = if (sets.all { it.type == RuleSetType.Local }) "本地" else if (local) "远程和本地" else "远程"
        val names = sets.any { domains(it) > 0 }
        val addresses = sets.any { ips(it) > 0 }
        return listOfNotNull(origin, if (names && addresses) "域名和 IP" else if (names) tr(S.domain) else if (addresses) "IP" else null).joinToString(" · ")
    }

    /** `远程 · 域名 · 12,480 条`. */
    fun line(r: RuleSetStatus): String {
        val count = (domains(r) + ips(r)).takeIf { it > 0 } ?: r.entries
        return listOfNotNull(kind(listOf(r)), if (count > 0) tr(S.quantity_550, n(count)) else null).joinToString(" · ")
    }

    /** When its content was changed last, in a row: `3 小时前更新`. */
    fun updated(r: RuleSetStatus, nowMs: Long): String =
        cachedDownload(r.code, r.updatedAtMs, nowMs) ?: r.updatedAtMs?.let { tr(S.updated_682, Format.ago(it, nowMs)) } ?: if (r.type == RuleSetType.Local) "" else "等待第一次下载"

    private fun n(v: Long) = NumberFormat.getIntegerInstance(java.util.Locale.ROOT).format(v)

    /** What a rule set holds: `12,480 个域名 · 230 个 IP 段`. */
    fun items(r: RuleSetStatus): String {
        val i = r.items ?: return if (r.entries > 0 || r.type == RuleSetType.Local) tr(S.quantity_550, n(r.entries)) else "—"
        val domains = i.domain + i.domainSuffix + i.domainKeyword + i.domainRegex
        val ips = i.ipCidr + i.sourceIpCidr
        val parts = listOfNotNull(if (domains > 0) "${n(domains)} 个域名" else null, if (ips > 0) "${n(ips)} 个 IP 段" else null)
        if (parts.isNotEmpty()) return parts.joinToString(" · ")
        return if (r.entries > 0) tr(S.quantity_550, n(r.entries)) else if (r.type == RuleSetType.Local) "空" else "—"
    }

    fun view(r: RuleSetStatus, nowMs: Long, errorKind: RuleSetErrorKind? = null): View {
        val entries = items(r)
        if (r.type == RuleSetType.Local) {
            return View("本地", entries, r.updatedAtMs?.let { "文件修改于 ${Format.ago(it, nowMs)}" } ?: tr(S.local_file), Tone.Muted, null)
        }
        val next = r.nextUpdateMs?.let { "下次检查 ${Format.until(it, nowMs)}" } ?: "正在检查"
        return when (r.result) {
            RuleSetResult.Failed -> {
                cachedDownload(r.code, r.updatedAtMs, nowMs)?.let { return View("远程", entries, it, Tone.Muted, next, short = it) }
                val meanwhile = r.updatedAtMs?.let { "仍在用 ${Format.ago(it, nowMs)}下载的内容" } ?: "现在按空规则集运行"
                View(
                    "远程", entries, "更新失败：${r.error ?: "原因不明"}，$meanwhile", Tone.Danger, next,
                    short = tr(S.update_failed_683, shortError(r.error, errorKind)), detail = meanwhile,
                )
            }
            RuleSetResult.NotModified -> View("远程", entries, TextTable.word.getValue("follow_state.current") + (r.checkedAtMs?.let { " · 检查于${Format.ago(it, nowMs)}" } ?: ""), Tone.Ok, next)
            RuleSetResult.Updated -> View("远程", entries, "更新于${Format.ago(r.updatedAtMs ?: r.checkedAtMs ?: nowMs, nowMs)}", Tone.Ok, next)
            else -> View("远程", entries, r.updatedAtMs?.let { "内容下载于${Format.ago(it, nowMs)}" } ?: Phrase.reason("rule_set.not_downloaded"), Tone.Muted, next)
        }
    }
}
