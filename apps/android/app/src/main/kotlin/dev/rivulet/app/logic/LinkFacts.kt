package dev.rivulet.app.logic

import dev.rivulet.control.InsightLeg
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/** What a connection's details list, in a fixed order so two records stay aligned. Never infer
 * HTTP requests from a flow or add overlapping timing measurements together. */
class LinkFacts(primary: LinkTrace, comparison: LinkTrace?, network: (String) -> String?) {
    sealed interface Value {
        data class Point(val point: LinkPoint) : Value

        data class Text(val text: String) : Value
    }

    data class Field(
        val title: String, val value: Value?,
        /** The other record's, when two are compared. */
        val other: Value? = null,
        val address: Boolean = false,
    ) {
        val changed: Boolean get() = if (value is Value.Point && other is Value.Point) value.point.id != other.point.id else value != other
    }

    data class Section(val title: String, val fields: List<Field>)

    val sections: List<Section>

    init {
        val both = comparison != null
        fun point(name: String, get: (LinkTrace) -> LinkPoint?) = Field(name, get(primary)?.let(Value::Point), comparison?.let(get)?.let(Value::Point))
        fun line(name: String, keep: Boolean = false, address: Boolean = false, get: (FlowRow) -> String?): Field? {
            fun read(t: LinkTrace) = get(t.row)?.takeIf { it.isNotEmpty() }?.let(Value::Text)
            val a = read(primary)
            val b = comparison?.let(::read)
            return if (keep || a != null || b != null) Field(name, a, b, address) else null
        }
        fun ms(v: Double?) = v?.let { FlowFacts.ms(it).text }
        fun direct(r: FlowRow) = (if (r === primary.row) primary else comparison)?.direct == true
        fun moved(r: FlowRow, bytes: Long) = if (r.kind == FlowRow.Kind.Rejected) null else Format.bytes(bytes)

        val route = listOf(point("来源") { it.source }.takeIf { both }, point("入口") { it.inlet }, point("命中规则") { it.rule }) +
            (0 until maxOf(primary.row.selectors.size, comparison?.row?.selectors?.size ?: 0)).map { i ->
                point(if (i == 0) "策略组" else if (i == 1) "下级组" else "下级组 $i") { it.groups.getOrNull(i) }
            } + listOf(point("出口") { it.exit }, point("目标") { it.host }.takeIf { both }, line("协议") { it.protocols })
        val metrics = listOf(
            if (both) line("结果") { if (InsightConnections.failed(it)) FlowFacts.failureWords(it, direct(it)) else it.ending ?: it.result } else null,
            line("开始") { clock(it.startedMs) },
            line("耗时") { r -> r.endedMs?.takeIf { it >= r.startedMs && !r.fellBack && r.tries.isEmpty() }?.let { FlowFacts.duration(it - r.startedMs).text } },
            line(InsightConnections.fallback) { r -> if (r.fellBack) tried(r) else null },
            line("失败") { r -> if (r.fellBack) null else tried(r) },
            line("首字节", keep = primary.row.kind != FlowRow.Kind.Rejected) { ms(it.timing?.firstDownloadMs) },
            line(Phrase.download) { moved(it, it.downloaded) },
            line(Phrase.upload) { moved(it, it.uploaded) },
        )
        val stages = listOf(
            // They follow one another and add up to the first byte.
            line("匹配规则") { ms(it.timing?.wait?.routingMs) },
            line(InsightLeg.Dns.title) { ms(it.timing?.wait?.dnsMs) },
            line(InsightLeg.Node.title) { ms(it.timing?.wait?.nodeMs) },
            line(InsightLeg.Site.title) { r -> ms(r.timing?.wait?.siteMs)?.let { (if (r.timing?.siteEstimated == true && !direct(r)) "≈ " else "") + it } },
            line(InsightLeg.Processing.title) { ms(it.timing?.wait?.processingMs) },
            line(FlowFacts.AWAITS_APP) { ms(it.timing?.wait?.appMs) },
            line("往返") { ms(it.transfer?.path?.rttMs) },
            line("排队") { r ->
                val path = r.transfer?.path
                val rtt = path?.rttMs
                val base = path?.baseRttMs
                path?.queueMs?.let(::ms) ?: if (rtt != null && base != null) "≈ " + ms(maxOf(0.0, rtt - base)) else null
            },
            line("重传段") { it.transfer?.path?.outRetransmitted?.toString() },
            line("乱序段") { it.transfer?.path?.inOutOfOrder?.toString() },
        )
        val addresses = listOf(
            line(Phrase.kind("network")) { it.networkId?.let(network) },
            line("复用") { r -> r.timing?.reused?.let { if (!it) "新建" else r.detail?.session?.let { s -> "会话 #${s.id}" } ?: "已复用" } },
            line("源地址", address = true) { it.source },
            line("目的地址", address = true) { it.destination },
            line("实际对端", address = true) { it.detail?.remote },
            line("DNS") { r ->
                r.detail?.dns?.lookups?.joinToString("\n") { l ->
                    listOfNotNull(l.queryType, l.server, l.addresses?.joinToString(", "), ms(l.elapsedMs), "缓存".takeIf { l.cached == true }).joinToString("  ")
                }
            },
        )
        val timed = listOfNotNull(primary.row, comparison?.row).any { r ->
            r.transfer?.path != null || r.timing?.wait != null
        }
        sections = listOf("实际路径" to route, "本次连接" to metrics, "分段与传输" to if (timed) stages else emptyList(), "网络与地址" to addresses)
            .map { (title, fields) -> Section(title, fields.filterNotNull()) }.filter { it.fields.isNotEmpty() }
    }

    companion object {
        fun clock(ms: Long): String = SimpleDateFormat("HH:mm:ss.SSS", Locale.ROOT).format(Date(ms))

        /** Each of its tries, or from when to when where they are many. */
        private fun tried(r: FlowRow): String =
            if (r.tries.size <= 8) r.tries.joinToString("\n") { clock(it.atMs) + "  :" + it.port }
            else "${clock(r.tries.first().atMs)} – ${clock(r.tries.last().atMs)}  ${r.times}"
    }
}
