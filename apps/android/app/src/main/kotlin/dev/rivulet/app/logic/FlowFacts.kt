package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.ClosedBy
import dev.rivulet.control.DomainSource
import dev.rivulet.control.FlowOriginKind
import dev.rivulet.control.InsightLeg
import dev.rivulet.control.InsightOutbound
import dev.rivulet.control.InsightOutboundStage
import dev.rivulet.control.TimingStage
import java.util.Locale
import kotlin.math.max
import kotlin.math.roundToLong

/**
 * One connection's details as the insight page shows them (the Apple apps' `FlowFacts`,
 * `detail.tpl.html`): a header, then blocks whose title line gives the block's conclusion. A row
 * the kernel gave no value for is left out; a block left without rows or conclusion is left out.
 */
object FlowFacts {
    enum class Tone {
        Plain,

        /** The longest stage. */
        Top,

        /** Slower than the reference's P90, or a path ratio past its mark. */
        Warn,

        /** Where it failed. */
        Bad,
    }

    /** A number and its unit apart: `238` `ms`, `54` `MB`; [unit] is empty for words. */
    data class Figure(val value: String, val unit: String = "") {
        val text: String get() = if (unit.isEmpty()) value else "$value $unit"
    }

    sealed interface Value {
        data class Text(val text: String) : Value

        /** A machine value in a fixed-width face: an address. */
        data class Mono(val text: String) : Value

        /** A long path: its short name, copied and opened in full. */
        data class Path(val short: String, val full: String) : Value

        /** Words then a machine value after them: `TUN` `[fd00::7]:52256`. */
        data class Labelled(val label: String, val mono: String) : Value
    }

    data class Row(
        val key: String,
        val value: Value,
        /** A mark after the key: `估算`. */
        val mark: String? = null,
        /** The usual value, set dim before the value: `平时 190 ms`. */
        val usual: String? = null,
        val tone: Tone = Tone.Plain,
    )

    /** A block's conclusion: a figure, a name, or a name with a small figure after it
     * (`Spotify Helper` `3057`). */
    sealed interface Summary {
        data class Of(val figure: Figure) : Summary
        data class Name(val name: String) : Summary
        data class Named(val name: String, val small: String) : Summary
    }

    data class Section(val title: String, val summary: Summary?, val tone: Tone, val rows: List<Row>)

    enum class State(private val localized: () -> String) {
        Active({ tr(S.active_status) }), Ended({ tr(S.ended) }), Failed({ tr(S.failed) }), Rejected({ tr(S.block) }), FellBack({ InsightConnections.fallback });

        val title: String get() = localized()
    }

    /** Where it failed, in words, and the kernel's own words after it. */
    data class Failure(val words: String, val raw: String?)

    data class Header(
        /** Who started it; null when the kernel did not say. */
        val from: String?,
        /** An unknown process: set dim. */
        val fromUnknown: Boolean,
        val title: String,
        val state: State,
        val failure: Failure? = null,
        /** 下载、上传、峰值、当前, null for none. */
        val down: Figure? = null,
        val up: Figure? = null,
        val peak: Figure? = null,
        val current: Figure? = null,
    )

    data class Sheet(val header: Header, val sections: List<Section>)

    /** What the sheet is read against. */
    data class Context(
        /** The way out's role (direct, a node, an endpoint). */
        val role: Catalog.Role? = null,
        /** The way out's figures, for its usual node round trip or connect time. */
        val outbound: InsightOutbound? = null,
        /** The origin's name, as the list says it. */
        val from: String? = null,
        /** The rule it took, as the rules page names it. */
        val rule: String? = null,
        val nowMs: Long = System.currentTimeMillis(),
    )

    fun sheet(r: FlowRow, c: Context): Sheet {
        val direct = c.role == Catalog.Role.Direct
        val sections = buildList {
            if (r.kind != FlowRow.Kind.Rejected) firstByte(r, c, direct)?.let(::add)
            add(exit(r, c, direct))
            path(r)?.let(::add)
            add(origin(r, c))
            add(target(r, direct))
            time(r, c)?.let(::add)
        }
        return Sheet(header(r, c, direct), sections.filter { it.summary != null || it.rows.isNotEmpty() })
    }

    // MARK: Header

    fun state(r: FlowRow): State = when (r.kind) {
        FlowRow.Kind.Active -> State.Active
        FlowRow.Kind.Rejected -> if (r.fellBack) State.FellBack else State.Rejected
        FlowRow.Kind.Ended -> if (InsightConnections.blocked(r)) State.Rejected else if (InsightConnections.failed(r)) State.Failed else State.Ended
    }

    private fun header(r: FlowRow, c: Context, direct: Boolean): Header {
        val s = state(r)
        val h = Header(
            from = if (r.origin?.kind == FlowOriginKind.Local) null else c.from ?: r.origin?.let { InsightConnections.name(it) },
            fromUnknown = r.origin?.kind == FlowOriginKind.System && r.origin.key == "unknown",
            title = r.target?.let(InsightConnections::name) ?: r.host, state = s,
        )
        return when (s) {
            State.Failed -> h.copy(failure = Failure(failureWords(r, direct), raw(r)))
            State.Rejected, State.FellBack -> h.copy(failure = Failure(r.ending ?: tr(S.block), null))
            State.Active, State.Ended -> h.copy(
                down = bytes(r.downloaded), up = bytes(r.uploaded), peak = peak(r)?.let(::rate),
                current = if (r.kind == FlowRow.Kind.Active) max(r.downRate, r.upRate).let { if (it > 0) rate(it.toDouble()) else Figure(tr(S.idle)) } else null,
            )
        }
    }

    /** Where it failed: `节点连网站时断开`; the failure's own word when the kernel gave no stage. */
    fun failureWords(r: FlowRow, direct: Boolean): String = when (val f = r.timing?.failedStage) {
        TimingStage.Resolve -> tr(S.dns_lookup_failed)
        TimingStage.Connect -> if (direct) tr(S.site_connection_failed) else tr(S.node_connection_failed)
        TimingStage.Tls -> tr(S.node_handshake_failed)
        TimingStage.Confirm -> if (direct) tr(S.disconnected_before_response) else tr(S.disconnected_while_node_connected_to_site)
        TimingStage.Transfer -> tr(S.disconnected_during_transfer)
        is TimingStage.Unknown -> f.raw
        null -> r.failure?.let { tr(S.failure_reason, it) } ?: tr(S.failed)
    }

    /** Prefer the reason code. Older kernels only gave the side and error (`对方一侧中断 · connection aborted`). */
    fun raw(r: FlowRow): String? {
        if (r.endCode != null && r.ending != null) return r.ending
        val e = r.endError?.takeIf { it.isNotEmpty() } ?: return r.ending
        // `remote download: connection aborted`
        val parts = e.split(":", limit = 2).map { it.trim() }
        if (parts.size != 2) return e
        val side = when {
            parts[0].startsWith("remote") -> tr(S.remote_side_interrupted)
            parts[0].startsWith("app") -> tr(S.app_interrupted)
            else -> null
        }
        return side?.let { "$it · ${parts[1]}" } ?: e
    }

    /** The fastest second, from the rate curve or the transfer's own peak, in bytes per second. */
    fun peak(r: FlowRow): Double? {
        val curve = r.detail?.rate
        if (curve != null && curve.stepMs > 0) {
            val per = 1000.0 / curve.stepMs
            val top = max(curve.down.maxOrNull() ?: 0, curve.up.maxOrNull() ?: 0) * per
            if (top > 0) return top
        }
        val bits = max(r.transfer?.down?.peakBps ?: 0, r.transfer?.up?.peakBps ?: 0)
        return if (bits > 0) bits / 8.0 else null
    }

    private fun bytes(v: Long): Figure = Format.split(v.toDouble()).let { Figure(it.first, it.second) }

    private fun rate(v: Double): Figure = Format.split(v).let { Figure(it.first, Format.perSecond(it.second)) }

    /** `238` `ms`, `8.4` `ms`. */
    fun ms(v: Double): Figure {
        val text = Insight.ms(v)
        val space = text.lastIndexOf(' ')
        return if (space < 0) Figure(text) else Figure(text.substring(0, space), text.substring(space + 1))
    }

    // MARK: 首字节

    /** The part of the wait that is the app's own: connected, and nothing asked for yet. */
    val AWAITS_APP: String get() = tr(S.waiting_for_app)

    private fun firstByte(r: FlowRow, c: Context, direct: Boolean): Section? {
        val t = r.timing ?: return null
        val failedAt = t.failedStage
        val rows = mutableListOf<Pair<Row, Double?>>()
        fun usual(stage: InsightOutboundStage?): Pair<String?, Double?> {
            val ref = stage?.reference ?: return null to null
            return ref.medianMs?.let { tr(S.usually) + Insight.ms(it) } to ref.p90Ms
        }
        fun add(key: String, v: Double?, mark: String? = null, ref: Pair<String?, Double?> = null to null, failedHere: Boolean = false) {
            if (failedHere) {
                rows += Row(key, Value.Text(if (v == null) tr(S.disconnect) else Insight.ms(v)), mark = mark, tone = Tone.Bad) to null
                return
            }
            v ?: return
            val slow = ref.second?.let { v > it } ?: false
            rows += Row(key, Value.Text(Insight.ms(v)), mark = mark, usual = ref.first, tone = if (slow) Tone.Warn else Tone.Plain) to v
        }
        // They follow one another and add up to it.
        val wait = t.wait
        add(tr(S.matching_rule), wait?.routingMs)
        add(InsightLeg.Dns.title, wait?.dnsMs, failedHere = failedAt == TimingStage.Resolve)
        add(InsightLeg.Node.title, wait?.nodeMs, failedHere = !direct && (failedAt == TimingStage.Connect || failedAt == TimingStage.Tls))
        add(InsightLeg.Site.title, wait?.siteMs, mark = tr(S.estimate).takeIf { !direct && t.siteEstimated == true }, ref = if (direct) usual(c.outbound?.connect) else null to null,
            failedHere = failedAt == if (direct) TimingStage.Connect else TimingStage.Confirm)
        add(InsightLeg.Processing.title, wait?.processingMs, failedHere = direct && failedAt == TimingStage.Confirm)
        add(AWAITS_APP, wait?.appMs)
        if (rows.isEmpty() && t.firstDownloadMs == null) return null
        val out = rows.map { it.first }.toMutableList()
        val longest = rows.mapNotNull { it.second }.maxOrNull()
        if (rows.size > 1 && longest != null) {
            val i = rows.indices.firstOrNull { rows[it].second == longest && out[it].tone == Tone.Plain }
            if (i != null) out[i] = out[i].copy(tone = Tone.Top)
        }
        val summary = Summary.Of(t.firstDownloadMs?.let(::ms) ?: Figure("—"))
        return Section(tr(S.first_byte_label), summary, if (out.any { it.tone == Tone.Warn }) Tone.Warn else Tone.Plain, out)
    }

    // MARK: 出口

    private fun exit(r: FlowRow, c: Context, direct: Boolean): Section {
        val rows = mutableListOf<Row>()
        var rule = c.rule ?: r.rule
        r.selectors.firstOrNull()?.let { rule += " › " + it.group }
        if (rule.isNotEmpty()) rows += Row(Phrase.rule, Value.Text(rule))
        val name = when {
            r.fellBack && r.outbound.isNotEmpty() -> if (direct) Phrase.direct else r.outbound
            r.kind == FlowRow.Kind.Rejected || c.role == Catalog.Role.Block -> tr(S.block)
            direct -> Phrase.direct
            else -> {
                r.detail?.remote?.let { rows += Row(tr(S.node_address), Value.Mono(it)) }
                val s = r.detail?.session
                val mode = r.timing?.let { if (it.reused == true) tr(S.reused) else tr(S.action_new) }
                if (s != null) {
                    val prefix = mode?.let { "$it · " }.orEmpty()
                    rows += Row(tr(S.session), Value.Text(tr(S.concurrent_established, prefix, s.flows, shortClock(s.establishedMs))))
                } else if (mode != null) {
                    rows += Row(tr(S.session), Value.Text(mode))
                }
                r.timing?.nodeRttMs?.let { rtt ->
                    val usual = c.outbound?.nodeRtt?.reference
                    rows += Row(tr(S.round_trip_label), Value.Text(Insight.ms(rtt)), usual = usual?.medianMs?.let { tr(S.usually) + Insight.ms(it) }, tone = if (usual?.p90Ms?.let { rtt > it } == true) Tone.Warn else Tone.Plain)
                }
                r.outbound
            }
        }
        return Section(tr(S.outbound), if (name.isEmpty()) null else Summary.Name(name), if (rows.any { it.tone == Tone.Warn }) Tone.Warn else Tone.Plain, rows)
    }

    // MARK: 链路

    /** The mark past which the retransmitted share is set amber. */
    const val RETRANSMIT_MARK = 0.02

    /** The same for the out-of-order share (one loss puts several segments out of order). */
    const val OUT_OF_ORDER_MARK = 0.05

    private fun path(r: FlowRow): Section? {
        val p = r.transfer?.path ?: return null
        val rows = mutableListOf<Row>()
        val rtt = p.rttMs
        val base = p.baseRttMs
        val queue = p.queueMs ?: if (rtt != null && base != null) max(0.0, rtt - base) else null
        if (queue != null) rows += Row(tr(S.queued), Value.Text(if (queue < 1) tr(S.none_label) else Insight.ms(queue)))
        var warn = false
        val out = p.outSegments
        val re = p.outRetransmitted
        if (out != null && out > 0 && re != null) {
            val share = re.toDouble() / out
            warn = warn || share > RETRANSMIT_MARK
            rows += Row(tr(S.retransmits), Value.Text(percent(share)), tone = if (share > RETRANSMIT_MARK) Tone.Warn else Tone.Plain)
        }
        val inn = p.inSegments
        val ooo = p.inOutOfOrder
        if (inn != null && inn > 0 && ooo != null) {
            val share = ooo.toDouble() / inn
            warn = warn || share > OUT_OF_ORDER_MARK
            rows += Row(tr(S.out_of_order), Value.Text(percent(share)), tone = if (share > OUT_OF_ORDER_MARK) Tone.Warn else Tone.Plain)
        }
        if (rtt == null && rows.isEmpty()) return null
        return Section(tr(S.link), rtt?.let { Summary.Of(ms(it)) }, if (warn) Tone.Warn else Tone.Plain, rows)
    }

    private fun percent(v: Double): String = String.format(dev.rivulet.app.Language.locale, "%.1f%%", v * 100)

    // MARK: 来源

    private fun origin(r: FlowRow, c: Context): Section {
        val rows = mutableListOf<Row>()
        val from = c.from ?: r.origin?.let { InsightConnections.name(it) }
        var summary: Summary? = null
        val p = r.process
        if (!p.isNullOrEmpty() && p != from && p != r.origin?.key) {
            summary = r.detail?.pid?.let { Summary.Named(p, it.toString()) } ?: Summary.Name(p)
        }
        r.detail?.processPath?.takeIf { it.isNotEmpty() }?.let { rows += Row(tr(S.path), Value.Path(shortPath(it), it)) }
        if (r.inbound.isNotEmpty() || r.source.isNotEmpty()) rows += Row(tr(S.entry), Value.Labelled(inboundName(r.inbound), r.source))
        return Section(tr(S.source), summary, Tone.Plain, rows)
    }

    /** `Spotify.app` for a path inside an app bundle, else the file's name. */
    fun shortPath(path: String): String {
        val parts = path.split('/').filter { it.isNotEmpty() }
        return parts.firstOrNull { it.endsWith(".app") } ?: parts.lastOrNull() ?: path
    }

    /** The inbound's tag, `TUN` for the system's tunnel. */
    private fun inboundName(tag: String): String = if (tag.lowercase().startsWith("tun")) "TUN" else tag

    // MARK: 目标

    private fun target(r: FlowRow, direct: Boolean): Section {
        val rows = mutableListOf<Row>()
        val host = r.host
        val (destHost, port) = HostPort.split(r.destination)
        val remote = r.detail?.remote
        if (direct && remote != null) {
            val a = HostPort.split(remote).first
            if (a != host) rows += Row(tr(S.address), Value.Mono(a))
        } else if (isAddress(destHost) && destHost != host && r.domainSource != DomainSource.Fakeip) {
            rows += Row(tr(S.address), Value.Mono(destHost))
        }
        if (!port.isNullOrEmpty()) rows += Row(tr(S.port), Value.Text("$port · ${r.network.raw.uppercase()}"))
        handshake(r, host)?.let { rows += Row(Phrase.stage("tls"), Value.Text(it)) }
        domainSource(r)?.let { rows += Row(tr(S.domain_source), Value.Text(it)) }
        val shown = if (isAddress(host)) r.target?.let(InsightConnections::name) ?: host else host
        return Section(tr(S.destination), Summary.Name(shown), Tone.Plain, rows)
    }

    fun isAddress(s: String): Boolean =
        s.isNotEmpty() && s.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' || it == '.' || it == ':' } &&
            ('.' in s || ':' in s) && s.any { it.isDigit() }

    /** `TLS · h2, http/1.1`; the server name only when it differs from the host. Nothing when it
     * would only repeat that the name came from the TLS handshake. */
    fun handshake(r: FlowRow, host: String): String? {
        val h = r.detail?.handshake ?: return null
        val parts = mutableListOf<String>()
        val sni = h.sni
        val http = h.host
        if (sni != null) {
            parts += if (h.quic == true) "QUIC" else "TLS"
            if (sni != host) parts += sni
        } else if (http != null) {
            parts += "HTTP"
            if (http != host) parts += http
        }
        h.alpn?.takeIf { it.isNotEmpty() }?.let { parts += it.joinToString(", ") }
        if (parts.size == 1 && r.domainSource == DomainSource.Sniff) return null
        return parts.takeIf { it.isNotEmpty() }?.joinToString(" · ")
    }

    /** Where the name came from: `FakeIP 反查 · 14:22:50 A`, `TLS 嗅探`. */
    fun domainSource(r: FlowRow): String? {
        if (r.domain == null) return null
        return when (val s = r.domainSource ?: return null) {
            DomainSource.Request -> tr(S.from_request)
            DomainSource.Fakeip -> r.detail?.dns?.fakeip?.let { tr(S.reverse_fakeip, Format.clock(it.queriedMs), it.queryType) } ?: tr(S.reverse_fakeip_label)
            DomainSource.Reverse -> tr(S.reverse_dns)
            DomainSource.Sniff -> {
                val h = r.detail?.handshake
                val proto = r.sniff?.protocol?.lowercase()
                when {
                    h?.quic == true -> tr(S.quic_detection)
                    h?.sni != null || proto == "tls" -> tr(S.tls_detection)
                    h?.host != null || proto == "http" -> tr(S.http_detection)
                    else -> tr(S.first_packet_detection)
                }
            }
            is DomainSource.Unknown -> s.raw
        }
    }

    // MARK: 时间

    private fun time(r: FlowRow, c: Context): Section? {
        if (r.startedMs <= 0 && r.endedMs == null) return null
        val rows = mutableListOf<Row>()
        if (r.kind == FlowRow.Kind.Rejected) {
            (r.endedMs ?: r.startedMs.takeIf { it > 0 })?.let { rows += Row(tr(S.timestamp), Value.Text(Format.clock(it))) }
            return Section(tr(S.time), null, Tone.Plain, rows)
        }
        rows += Row(tr(S.start_time), Value.Text(Format.clock(r.startedMs)))
        val failed = state(r) == State.Failed
        val ended = r.endedMs
        if (r.kind == FlowRow.Kind.Ended && !failed && ended != null) rows += Row(tr(S.end), Value.Text(Format.clock(ended)))
        r.detail?.closedBy?.let { rows += Row(tr(S.closed_by), Value.Text(closedBy(it))) }
        r.detail?.droppedReason?.let { rows += Row(tr(S.close_reason), Value.Text(ReasonText.text(it.code, it.params, r.detail.dropped.orEmpty()))) }
            ?: r.detail?.dropped?.let { rows += Row(tr(S.original_reason), Value.Text(it)) }
        val end = ended ?: max(0, c.nowMs)
        return Section(tr(S.time), Summary.Of(duration(if (end > r.startedMs) end - r.startedMs else 0)), Tone.Plain, rows)
    }

    /** `17 分 17 秒` as a figure whose units are set small: the whole string, units inline. */
    fun duration(ms: Long): Figure {
        if (ms < 1000) return ms(ms.toDouble())
        val s = ms / 1000.0
        if (s < 9.95) return Figure(String.format(dev.rivulet.app.Language.locale, "%.1f", s), tr(S.seconds_unit))
        val whole = s.roundToLong()
        return when {
            whole < 60 -> Figure("$whole", tr(S.seconds_unit))
            whole < 3600 -> Figure(tr(S.minutes_detail, whole / 60, whole % 60), tr(S.seconds_unit))
            else -> Figure(tr(S.hours_detail, whole / 3600, whole % 3600 / 60), tr(S.minutes_unit))
        }
    }

    fun closedBy(c: ClosedBy): String = when (c) {
        ClosedBy.Client -> tr(S.app_closed_first)
        ClosedBy.Remote -> tr(S.remote_closed_first)
        ClosedBy.Idle -> Phrase.reason("flow.idle_timeout")
        ClosedBy.Error -> tr(S.error)
        ClosedBy.Kernel -> tr(S.closed_by_rivulet)
        is ClosedBy.Unknown -> c.raw
    }

    private fun shortClock(ms: Long): String = Format.clock(ms).take(5)
}
