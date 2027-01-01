package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.FlowOrigin
import dev.rivulet.control.FlowOriginKind
import dev.rivulet.control.FlowTarget
import dev.rivulet.control.FlowTargetKind
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.TextTable

/** The words and choices of the insight page's 连接: who started a connection, where it went, its
 * way out, and which connections show (the Apple apps' `InsightConnections`). */
object InsightConnections {
    /** Which connections count: the toolbar's 全部、活动、失败、拦截. */
    enum class Show(private val localized: () -> String) {
        All({ tr(S.all) }), Active({ tr(S.active_status) }), Failed({ tr(S.failed) }), Rejected({ tr(S.block) });

        val title: String get() = localized()
    }

    /** An origin in words: an app's own name when [appName] knows it, a process, a device's
     * address, what the kernel itself was doing. */
    fun name(o: FlowOrigin, appName: (String) -> String? = { null }): String = when (o.kind) {
        FlowOriginKind.App -> appName(o.key) ?: o.name ?: o.key
        FlowOriginKind.System -> if (o.key == "unknown") tr(S.unknown_process) else o.key
        FlowOriginKind.Device -> o.key
        FlowOriginKind.Local -> Phrase.kind("device")
        FlowOriginKind.Rivulet -> "Rivulet · " + purpose(o.key)
        is FlowOriginKind.Unknown -> o.key
    }

    /** What the kernel's own connections were for (`origin.key` of `rivulet`). */
    fun purpose(key: String): String = when (key) {
        "endpoints" -> tr(S.network_endpoint)
        "icons" -> tr(S.site_icon)
        "subscriptions" -> Phrase.kind("subscription")
        "rule_sets" -> Phrase.kind("rule_set")
        "diagnostics" -> tr(S.latency_tests_and_diagnostics)
        "dns" -> "DNS"
        "nodes" -> tr(S.node_connection)
        "other" -> tr(S.other)
        else -> key
    }

    /** A target in words: the site, a Tailscale device's name, 局域网, an address. */
    fun name(t: FlowTarget): String = when (t.kind) {
        FlowTargetKind.Domain, FlowTargetKind.Address -> t.key
        FlowTargetKind.Peer -> t.name ?: t.key
        FlowTargetKind.Lan -> TextTable.word.getValue("link_path.lan")
        is FlowTargetKind.Unknown -> t.key
    }

    /** Whether an ended connection failed on the way. One its own app gave up did not
     * ([FlowRow.failure]): browsers do that all the time. */
    fun failed(r: FlowRow): Boolean = r.kind == FlowRow.Kind.Ended && (r.timing?.failedStage != null || r.failure != null)

    /** Whether the DNS server blocks its name, as one that filters advertisements does. Then nothing
     * failed. */
    fun blocked(r: FlowRow): Boolean = r.kind == FlowRow.Kind.Ended && r.endCode == ReasonCode.DnsBlocked

    /** What the kernel had the app do instead of QUIC. */
    val fallback: String get() = TextTable.action.getValue("refuse_quic")

    /** The way out a row names: the node, 直连, the endpoint; 拦截 for a refused one. */
    fun exit(r: FlowRow, role: Catalog.Role?): String = when {
        r.kind == FlowRow.Kind.Rejected && !(r.fellBack && r.outbound.isNotEmpty()) || role == Catalog.Role.Block -> tr(S.block)
        else -> Labels.outbound(r.outbound).ifEmpty { tr(S.unrouted) }
    }
}
