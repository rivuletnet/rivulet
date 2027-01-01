package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.CaptureActual
import dev.rivulet.control.CaptureSettings
import dev.rivulet.control.CaptureStatus
import dev.rivulet.control.DiagnoseAssumption
import dev.rivulet.control.DiagnoseDnsCache
import dev.rivulet.control.DiagnoseDnsQuery
import dev.rivulet.control.DiagnoseEvent
import dev.rivulet.control.DiagnoseEventKind
import dev.rivulet.control.DiagnoseFailure
import dev.rivulet.control.DiagnoseFailureClass
import dev.rivulet.control.DiagnoseNetwork
import dev.rivulet.control.Diagnosis
import dev.rivulet.control.InsightLeg
import dev.rivulet.control.InsightSiteOutbound
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.TextTable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.doubleOrNull

/**
 * How the diagnose page shows `diagnose.run`, as the Apple apps' `DiagnoseRow`: the kernel runs
 * the steps; this puts each step's result into a row of words and figures.
 */
data class DiagnoseRow(
    val step: Step,
    val state: State,
    /** The key value on the row: `93.184.215.14 · hosts:12`, `#3 example sites → proxy`. */
    val value: String,
    val elapsedMs: Long,
    val elapsedUs: Long?,
    /** Label and value pairs shown when the row is expanded. */
    val details: List<Detail>,
) {
    enum class Step(private val localized: () -> String) {
        Capture({ tr(S.capture) }), Dns({ "DNS" }), Route({ tr(S.routing) }), Probe({ tr(S.probe) }), Events({ tr(S.events) });

        val title: String get() = localized()
    }

    enum class State { Ok, Warning, Failed, Skipped }

    /** A detail; [help] is the kernel's English when it says more than [value]. */
    data class Detail(val label: String, val value: String, val help: String? = null)

    /** `1.8 ms`, `412 ms`. */
    val elapsed: String get() = Format.ms(elapsedUs, elapsedMs)

    companion object {
        fun rows(d: Diagnosis): List<DiagnoseRow> {
            val failures = listOf(d.capture.failure, d.dns.failure, d.route.failure, d.probe.failure, d.events.failure)
            val rows = listOf(capture(d), dns(d), route(d), probe(d), events(d))
            // A failed step without a result to show leads with why it failed.
            return rows.mapIndexed { i, r ->
                val f = failures[i]
                if (f != null && r.value in setOf("—", Phrase.reason("dns.no_addresses"), tr(S.not_connected_status))) r.copy(value = ReasonText.text(f.code, f.params, failureLabel(f.`class`))) else r
            }
        }

        private fun state(failure: DiagnoseFailure?, skipped: String?): State = when {
            failure != null -> State.Failed
            skipped != null -> State.Skipped
            else -> State.Ok
        }

        /** The failure, why the step was skipped (`code` and `params` are the skip's), and the
         * kernel's assumptions. */
        private fun common(
            assumptions: List<String>, details: List<DiagnoseAssumption>?, failure: DiagnoseFailure?, skipped: String?, code: ReasonCode?, params: Map<String, JsonElement>?,
        ): List<Detail> = buildList {
            if (failure != null) {
                add(Detail(failureLabel(failure.`class`), ReasonText.text(failure.code, failure.params, failure.message), ReasonText.help(failure.code, failure.params, failure.message)))
            }
            if (skipped != null) {
                val text = ReasonText.text(code, params, skipped)
                add(Detail(tr(S.skip), text, skipped.takeIf { it != text }))
            }
            if (!details.isNullOrEmpty()) {
                details.forEach {
                    val text = ReasonText.text(it.code, it.params, it.message)
                    add(Detail(tr(S.prerequisite), text, it.message.takeIf { m -> m != text }))
                }
            } else {
                // Kernels older than the coded assumptions only send the English words.
                assumptions.forEach { add(Detail(tr(S.prerequisite), it)) }
            }
        }

        private fun capture(d: Diagnosis): DiagnoseRow {
            val s = d.capture
            val details = mutableListOf<Detail>()
            var value = "—"
            var state = state(s.failure, s.skipped)
            s.result?.let { c ->
                val desired = CaptureText.label(c.desired)
                if (c.actual.systemProxy == c.desired.systemProxy && c.actual.tun == c.desired.tun) {
                    value = desired
                } else {
                    value = "$desired · ${CaptureText.tag(c)}"
                    // A mismatch is worth a look; it does not stop the other steps.
                    if (state == State.Ok) state = State.Warning
                }
                details += Detail(tr(S.expected), desired + (c.desired.inbound?.let { " · $it" } ?: ""))
                details += Detail(tr(S.actual), CaptureText.label(c.actual) ?: tr(S.can_t_read))
                c.tun?.let { tun ->
                    details += Detail(tr(S.action_interface), "${tun.`interface`} · ${if (tun.interfacePresent == true) tr(S.present_status) else tr(S.missing_status)}")
                    tun.routesMissing?.takeIf { it.isNotEmpty() }?.let { details += Detail(tr(S.missing_route), it.joinToString(Format.listSeparator)) }
                }
                c.systemProxy?.http?.takeIf { it.enabled }?.let { details += Detail(Phrase.word("capture_way.system_proxy"), "${it.host ?: "—"}:${it.port ?: "—"}") }
                if (c.code != null || c.reason != null) {
                    val reason = c.reason.orEmpty()
                    details += Detail(tr(S.reason), ReasonText.text(c.code, c.params, reason), ReasonText.help(c.code, c.params, reason))
                }
            }
            details += common(s.assumptions, s.assumptionDetails, s.failure, s.skipped, s.code, s.params)
            return DiagnoseRow(Step.Capture, state, value, s.elapsedMs, s.elapsedUs, details)
        }

        private fun dns(d: Diagnosis): DiagnoseRow {
            val s = d.dns
            val details = mutableListOf<Detail>()
            var value = if (s.skipped == null) "—" else tr(S.skip)
            s.result?.let { r ->
                val first = r.addresses.take(2).joinToString(Format.listSeparator)
                val more = if (r.addresses.size > 2) tr(S.and_others_total, r.addresses.size) else ""
                val source = r.queries.firstOrNull { it.addresses.isNotEmpty() }?.let(::answerSource)
                value = if (r.addresses.isEmpty()) Phrase.reason("dns.no_addresses") else first + more + (source?.let { " · $it" } ?: "")
                for (q in r.queries) {
                    val parts = mutableListOf<String>()
                    // A failed query says why at the end instead of `没有地址`.
                    when {
                        q.addresses.isNotEmpty() -> parts += q.addresses.joinToString(Format.listSeparator)
                        q.rcode != null -> parts += q.rcode!!
                        q.failure == null -> parts += Phrase.reason("dns.no_addresses")
                    }
                    parts += answerSource(q)
                    q.cache?.let { parts += cacheLabel(it) }
                    q.failure?.let { parts += ReasonText.text(it.code, it.params, it.message) }
                    details += Detail(q.queryType, parts.joinToString(" · "))
                }
            }
            details += common(s.assumptions, s.assumptionDetails, s.failure, s.skipped, s.code, s.params)
            return DiagnoseRow(Step.Dns, state(s.failure, s.skipped), value, s.elapsedMs, s.elapsedUs, details)
        }

        /** Where an answer came from: `hosts:12`, `dns.hosts`, the server (and the member of a
         * server group that answered). */
        fun answerSource(q: DiagnoseDnsQuery): String {
            val h = q.hosts
            if (h != null && h !is JsonNull) {
                val obj = h as? JsonObject
                val lines = (obj?.get("lines") as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.doubleOrNull?.toLong()?.toString() }
                if (!lines.isNullOrEmpty()) return "hosts:" + lines.joinToString(",")
                return (obj?.get("source") as? JsonPrimitive)?.content ?: "hosts"
            }
            val server = q.server ?: "—"
            val answer = q.answerServer
            return if (answer != null && answer != server) "$server › $answer" else server
        }

        fun cacheLabel(c: DiagnoseDnsCache): String = when (c) {
            DiagnoseDnsCache.Hit -> tr(S.cache)
            DiagnoseDnsCache.Miss -> tr(S.lookup)
            DiagnoseDnsCache.Stale -> tr(S.stale_cache)
            DiagnoseDnsCache.Merged -> tr(S.merged_query)
            is DiagnoseDnsCache.Unknown -> c.raw
        }

        private fun route(d: Diagnosis): DiagnoseRow {
            val s = d.route
            val details = mutableListOf<Detail>()
            var value = "—"
            s.result?.let { r ->
                val rule = r.rule?.let { i -> "#${i + 1}" + (r.ruleName?.let { " $it" } ?: "") } ?: tr(S.default_label)
                // Worded as the connections page does: the groups, then the node.
                val chain = r.chain.ifEmpty { listOf(r.outbound ?: "—") }.map(Labels::outbound)
                val target = if (r.reject != null) tr(S.block) else chain.joinToString(" → ")
                value = "$rule → $target"
                details += Detail(Phrase.rule, rule)
                if (r.chain.isNotEmpty()) details += Detail(tr(S.link), r.chain.map(Labels::outbound).joinToString(" › "))
                r.outbound?.let { details += Detail(tr(S.outbound_label), Labels.outbound(it)) }
                r.reject?.let { details += Detail(tr(S.block), it.raw) }
            }
            details += common(s.assumptions, s.assumptionDetails, s.failure, s.skipped, s.code, s.params)
            return DiagnoseRow(Step.Route, state(s.failure, s.skipped), value, s.elapsedMs, s.elapsedUs, details)
        }

        private fun probe(d: Diagnosis): DiagnoseRow {
            val s = d.probe
            val details = mutableListOf<Detail>()
            var value = if (s.skipped == null) "—" else tr(S.skip)
            s.result?.let { p ->
                value = if (d.network == DiagnoseNetwork.Udp) {
                    when (p.udpSupported) {
                        true -> tr(S.udp_supported)
                        false -> tr(S.udp_unsupported)
                        null -> "—"
                    }
                } else if (p.tcpConnected && s.failure == null) { // reaching it is not much when the handshake then failed
                    if (p.tlsHandshake) tr(S.connected_tls) else tr(S.connected)
                } else {
                    tr(S.not_connected_status)
                }
                p.segments?.let { seg -> LatencyText.segments(seg).forEach { details += Detail(it.label, Format.ms(it.us, it.ms)) } }
            }
            details += common(s.assumptions, s.assumptionDetails, s.failure, s.skipped, s.code, s.params)
            return DiagnoseRow(Step.Probe, state(s.failure, s.skipped), value, s.elapsedMs, s.elapsedUs, details)
        }

        private fun events(d: Diagnosis): DiagnoseRow {
            val s = d.events
            val list = s.result.orEmpty()
            val problems = list.count { it.kind == DiagnoseEventKind.ComponentError || it.kind == DiagnoseEventKind.DnsFailed }
            var state = state(s.failure, s.skipped)
            if (state == State.Ok && problems > 0) state = State.Warning
            val value = when {
                list.isEmpty() -> tr(S.none_label)
                problems > 0 -> tr(S.total_errors, list.size, problems)
                else -> tr(S.record_count, list.size)
            }
            return DiagnoseRow(Step.Events, state, value, s.elapsedMs, s.elapsedUs, common(s.assumptions, s.assumptionDetails, s.failure, s.skipped, s.code, s.params))
        }

        /** A failure's class in a word or two. */
        fun failureLabel(c: DiagnoseFailureClass): String = when (c) {
            DiagnoseFailureClass.CaptureUnknown -> Phrase.reason("capture.read_failed")
            DiagnoseFailureClass.CaptureMismatch -> tr(S.capture_mismatch)
            DiagnoseFailureClass.Dns -> Phrase.reason("dns.failed")
            DiagnoseFailureClass.NoAddresses -> Phrase.reason("dns.no_addresses")
            DiagnoseFailureClass.Timeout -> Phrase.timeout
            DiagnoseFailureClass.Rejected -> tr(S.blocked_status)
            DiagnoseFailureClass.NoRoute -> Phrase.reason("route.no_route")
            DiagnoseFailureClass.OutboundUnavailable -> Phrase.bare(Phrase.reason("route.outbound_unavailable"))
            DiagnoseFailureClass.Unsupported -> Phrase.reason("outbound.unsupported")
            DiagnoseFailureClass.ConnectNode -> Phrase.reason("diagnose.connect_node")
            DiagnoseFailureClass.Handshake -> Phrase.reason("diagnose.handshake")
            DiagnoseFailureClass.ConnectTarget -> Phrase.reason("diagnose.connect_target")
            is DiagnoseFailureClass.Unknown -> c.raw
        }
    }
}

/** What a test found, in one line: whether the destination opens, how long that took and which
 * part of the way took the most. [way] is the way it went, with the time of each part. */
data class DiagnoseVerdict(val state: DiagnoseRow.State, val text: String, val way: InsightSiteOutbound?) {
    companion object {
        fun of(d: Diagnosis): DiagnoseVerdict {
            val probe = d.probe.result
            val way = probe?.way
            val failure = d.probe.failure ?: d.route.failure ?: d.dns.failure.takeIf { d.probe.skipped != null }
            fun said(ok: Boolean, text: String) = DiagnoseVerdict(if (ok) DiagnoseRow.State.Ok else DiagnoseRow.State.Failed, text, way)
            return when {
                d.route.result?.reject != null -> said(false, tr(S.blocked_status))
                failure != null -> said(false, ReasonText.join(Phrase.word("probe.fails"), ReasonText.text(failure.code, failure.params, DiagnoseRow.failureLabel(failure.`class`))))
                d.network == DiagnoseNetwork.Udp -> (probe?.udpSupported == true).let { said(it, if (it) tr(S.udp_supported) else tr(S.udp_unsupported)) }
                else -> {
                    val opens = Phrase.word(if (probe?.tlsHandshake == true) "probe.opens" else "probe.connects")
                    val slowest = way?.slowest?.let { TextTable.fill(Phrase.word("probe.slowest"), mapOf("leg" to it.title)) }
                    said(true, listOfNotNull(way?.response?.nowMs?.let { opens + " " + Insight.ms(it) } ?: opens, slowest).joinToString(Format.comma))
                }
            }
        }
    }
}

/** The part that took the longest, when there is more than one. */
val InsightSiteOutbound.slowest: InsightLeg?
    get() = segments?.takeIf { it.size > 1 }?.maxByOrNull { it.nowMs ?: 0.0 }?.leg

/** How a capture status reads, as the Apple apps' `CaptureLook`. */
object CaptureText {
    /** The switches that are on: `系统代理`, `TUN`, `系统代理和 TUN`, or `关`. */
    fun label(systemProxy: Boolean, tun: Boolean): String = when {
        systemProxy && tun -> tr(S.system_proxy_and_tun)
        systemProxy -> Phrase.word("capture_way.system_proxy")
        tun -> "TUN"
        else -> Phrase.word("switch.off")
    }

    fun label(d: CaptureSettings): String = label(d.systemProxy, d.tun)

    /** What the system shows; null when either way could not be read. */
    fun label(a: CaptureActual): String? {
        val systemProxy = a.systemProxy ?: return null
        val tun = a.tun ?: return null
        return label(systemProxy, tun)
    }

    /** A short tag when the system does not agree: `外部修改`, `路由缺失`. TUN first. */
    fun tag(s: CaptureStatus, external: Boolean = false): String {
        if (s.actual.tun != s.desired.tun) {
            if (s.actual.tun == null) return tr(S.can_t_read)
            if (!s.desired.tun) return tr(S.tun_still_active)
            val tun = s.tun ?: return tr(S.tun_off)
            return when {
                tun.interfacePresent == false -> tr(S.missing_interface)
                !tun.routesMissing.isNullOrEmpty() -> tr(S.missing_routes)
                external -> Phrase.reason("capture.external_change")
                else -> tr(S.mismatch)
            }
        }
        if (s.actual.systemProxy != s.desired.systemProxy) {
            if (s.actual.systemProxy == null) return tr(S.can_t_read)
            if (!s.desired.systemProxy) return tr(S.proxy_still_active)
            // The proxy settings no longer point at Rivulet: someone else changed them.
            return if (s.systemProxy?.owned == false || external) Phrase.reason("capture.external_change") else tr(S.not_applied_status)
        }
        return tr(S.mismatch)
    }
}

/** The timeline's filter: events grouped by what they are about. */
enum class DiagnoseEventGroup(private val localized: () -> String) {
    Network({ Phrase.kind("network") }), Capture({ tr(S.capture) }), Outbound({ tr(S.outbound_label) }), Group({ tr(S.group) }), Dns({ "DNS" });

    val title: String get() = localized()

    companion object {
        fun of(k: DiagnoseEventKind): DiagnoseEventGroup = when (k) {
            DiagnoseEventKind.CaptureChanged -> Capture
            DiagnoseEventKind.NetworkChanged -> Network
            DiagnoseEventKind.SelectorChanged, DiagnoseEventKind.GroupSwitched -> Group
            DiagnoseEventKind.DnsFailed -> Dns
            else -> Outbound
        }

        /** `出错`, `重建`, `切换`. */
        fun label(k: DiagnoseEventKind): String = when (k) {
            DiagnoseEventKind.CaptureChanged -> Phrase.reason("capture.changed")
            DiagnoseEventKind.ComponentError -> tr(S.error)
            DiagnoseEventKind.ComponentRebuilt -> tr(S.rebuild)
            DiagnoseEventKind.SelectorChanged -> tr(S.manual_switch)
            DiagnoseEventKind.GroupSwitched -> tr(S.automatic_switch)
            DiagnoseEventKind.LatencyTested -> Phrase.test
            DiagnoseEventKind.DnsFailed -> Phrase.reason("dns.failed")
            DiagnoseEventKind.NetworkChanged -> tr(S.network_change)
            is DiagnoseEventKind.Unknown -> k.raw
        }

        /** Whether an event reads as a problem. */
        fun isProblem(k: DiagnoseEventKind): Boolean = k == DiagnoseEventKind.ComponentError || k == DiagnoseEventKind.DnsFailed

        /** An event's line: what it is about and the kernel's reason in words. A capture change
         * reads as the capture switch does: `外部修改 · 想要 TUN · 实际 关`. An event without a
         * code this version knows shows the kernel's message. */
        fun message(e: DiagnoseEvent): String {
            val why = e.code?.let { ReasonText.phrase(it, e.params.orEmpty()) }
            val subject: String? = when (e.kind) {
                DiagnoseEventKind.CaptureChanged -> {
                    val c = e.capture ?: return why ?: e.message
                    val parts = mutableListOf(tr(S.expected_value, CaptureText.label(c.desired)), tr(S.actual_value, c.actual?.let(CaptureText::label) ?: tr(S.can_t_read)))
                    if (e.code == ReasonCode.CaptureExternalChange) parts.add(0, Phrase.reason("capture.external_change"))
                    c.mismatch?.let { m -> ReasonText.phrase(m.code, m.params)?.let { parts += it } }
                    return parts.joinToString(" · ")
                }
                DiagnoseEventKind.DnsFailed -> e.domain ?: e.names.firstOrNull()
                DiagnoseEventKind.SelectorChanged -> return if (e.names.size == 2) "${e.names[0]} → ${e.names[1]}" else e.message
                // The group, then the member it left and the one it chose.
                DiagnoseEventKind.GroupSwitched -> if (e.names.size == 3) "${e.names[0]} · ${e.names[1]} → ${e.names[2]}" else e.names.joinToString(" · ")
                // No reason of its own: the label says it.
                DiagnoseEventKind.NetworkChanged -> return why ?: ""
                // A result rather than a reason: `86 ms`.
                DiagnoseEventKind.LatencyTested -> if (why == null) return ReasonText.join(e.names.firstOrNull(), e.message) else e.names.joinToString(Format.listSeparator).ifEmpty { null }
                else -> e.names.joinToString(Format.listSeparator).ifEmpty { null }
            }
            return why?.let { ReasonText.join(subject, it) } ?: e.message
        }
    }
}
