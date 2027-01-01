package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionAction
import dev.rivulet.control.ConclusionButton
import dev.rivulet.control.ConclusionEnd
import dev.rivulet.control.ConclusionEnded
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionScope
import dev.rivulet.control.InsightFinding
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RuleSetErrorKind
import dev.rivulet.control.TextTable
import java.time.Instant
import java.time.ZoneId
import kotlin.math.roundToLong

/**
 * A conclusion's words: its headline from the text table's `conclusion` family, the line
 * under it from the `attention` family, filled from the conclusion's `args`. The table names
 * which placeholders the client works out ([args]); the rest are the args as they come.
 */
object ConclusionText {
    /** What a conclusion and its end have in common. */
    data class Said(
        val kind: String, val args: Map<String, String>, val action: ConclusionAction?,
        /** The phrase the kernel names in its `text` (`conclusion.node_slow/failing_more`): a
         * variant of the kind's, when the table has it. */
        val key: String = kind,
    )

    fun said(c: Conclusion) = Said(c.kind.raw, c.args.orEmpty(), c.action, key(c.kind.raw, c.text))

    fun said(c: ConclusionEnded) = Said(c.kind.raw, c.args.orEmpty(), c.action, key(c.kind.raw, c.text))

    /** The phrase a conclusion's or an attention item's `text` names; its [kind]'s without one. */
    fun key(kind: String, text: String): String = text.removePrefix("conclusion.").takeIf { text.startsWith("conclusion.") } ?: kind

    /** The phrase for the cause of an inference when its name alone says too much:
     * `{outbound} 或本地网络`. */
    fun cause(f: InsightFinding): String? =
        f.cause?.text?.takeIf { it.startsWith("word.") }?.let { TextTable.word[it.removePrefix("word.")] }

    /** The args with the values the table asks the client for: names, durations, days, sizes,
     * percentages and the table's own words. */
    fun args(kind: String, args: Map<String, String>, networkName: (String) -> String? = { null }): Map<String, String> {
        val out = HashMap(args)
        fun long(name: String) = args[name]?.toDoubleOrNull()?.toLong()
        fun list(name: String) = args[name]?.split(", ")?.filter { it.isNotEmpty() }.orEmpty()
        args["network"]?.let { out["network"] = networkName(it) ?: it }
        args["service"]?.let { out["service"] = args["site_name"] ?: SiteNames.title(it) }
        args["stage"]?.let { out["stage"] = TextTable.stage[it] ?: it }
        long("window_ms")?.let { out["window"] = duration(it) }
        for ((rate, percent) in listOf("failure_rate" to "failure_percent", "loss_rate" to "loss_percent"))
            args[rate]?.toDoubleOrNull()?.let { out[percent] = "${(it * 100).roundToLong()}" }
        if ("outbounds" in args) out["outbound_count"] = "${list("outbounds").size}"
        long("expire_ms")?.let { out["expire_day"] = day(it) }
        val used = long("used_bytes")
        val total = long("total_bytes")
        used?.let { out["used"] = Format.plan(it) }
        if (used != null && total != null) out["left"] = Format.plan(maxOf(total - used, 0))
        if ("states" in args) out["states"] = list("states").joinToString(Format.listSeparator, transform = Phrase::state)
        if ("stores" in args) out["stores"] = list("stores").joinToString(Format.listSeparator) { TextTable.word["state_store.$it"] ?: it }
        args["which"]?.let { out["which"] = ReasonText.word("capture_way", it) }
        // A rule set's or the managed profile's failure: the reason's phrase, else its category.
        if (kind == "rule_set_empty" || kind == "managed_failed") {
            val code = args["code"]?.let(ReasonCode::of)
            val phrase = code?.let { ReasonText.phrase(it, emptyMap()) }
            (phrase ?: args["category"]?.let { RuleSetText.category(RuleSetErrorKind.of(it)) })?.let { out["details"] = it }
        }
        return out
    }

    /** `hk-01 连不上`. */
    fun headline(s: Said, networkName: (String) -> String? = { null }): String =
        (TextTable.conclusion[s.key] ?: TextTable.conclusion[s.kind])?.let { TextTable.fill(it, args(s.kind, s.args, networkName)) }?.ifEmpty { null } ?: s.kind

    /** The figures under the headline: `1 分内 8 次握手失败`; null for a kind without them. */
    fun detail(s: Said, networkName: (String) -> String? = { null }): String? =
        (TextTable.attention[s.key] ?: TextTable.attention[s.kind])?.let { TextTable.fill(it, args(s.kind, s.args, networkName)) }?.ifEmpty { null }

    /** What the kernel does about it: `改走 IPv4`. */
    fun action(a: ConclusionAction?): String? = a?.let { TextTable.action[it.raw] ?: it.raw }

    /** A handled conclusion with what the kernel did: `IPv6 不通，改走 IPv4`. */
    fun handled(s: Said, networkName: (String) -> String? = { null }): String =
        listOfNotNull(headline(s, networkName), action(s.action)).joinToString(Format.comma)

    fun button(b: ConclusionButton): String = TextTable.button[b.raw] ?: b.raw

    fun level(l: ConclusionLevel): String = TextTable.level[l.raw] ?: l.raw

    fun end(e: ConclusionEnd): String = TextTable.conclusionEnd[e.raw] ?: e.raw

    fun scope(s: ConclusionScope): String = TextTable.word["scope.${s.raw}"] ?: s.raw

    /** The line under a conclusion on a detail page: `从 10:05 起 · 这家运营商 · 依据 46 次`. */
    fun meta(c: Conclusion): String = TextTable.fill(
        TextTable.word.getValue("conclusion_meta"),
        buildMap {
            put("since", Format.hourMinute(c.sinceMs))
            put("scope", scope(c.scope))
            if (c.evidence.count > 0) put("count", "${c.evidence.count}")
        },
    )

    /** `1 小时 2 分`, `3 分`, `40 秒`. */
    fun duration(ms: Long): String {
        val s = ms / 1000
        return when {
            s >= 3600 -> tr(S.duration_hours, s / 3600) + if (s % 3600 >= 60) tr(S.remaining_minutes, s % 3600 / 60) else ""
            s >= 60 -> tr(S.minutes_short, s / 60)
            else -> tr(S.duration_seconds, s)
        }
    }

    /** `12月14日`, in local time. */
    fun day(ms: Long, zone: ZoneId = ZoneId.systemDefault()): String {
        val d = Instant.ofEpochMilli(ms).atZone(zone)
        return Format.monthDay(d.toLocalDate())
    }
}
