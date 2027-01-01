package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionKind
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.DaemonInfo
import dev.rivulet.control.Event
import dev.rivulet.control.InsightCauseKind
import dev.rivulet.control.InsightFamily
import dev.rivulet.control.InsightFindings
import dev.rivulet.control.InsightOutbound
import dev.rivulet.control.InsightOutboundStage
import dev.rivulet.control.InsightOutbounds
import dev.rivulet.control.InsightRow
import dev.rivulet.control.InsightRttSource
import dev.rivulet.control.InsightServices
import dev.rivulet.control.InsightStage
import dev.rivulet.control.InsightStageSummary
import dev.rivulet.control.InsightState
import dev.rivulet.control.InsightSubjectKind
import dev.rivulet.control.LatencyResult
import dev.rivulet.control.Network
import dev.rivulet.control.NetworkIdentity
import dev.rivulet.control.NetworkKind
import dev.rivulet.control.NetworkNameSource
import dev.rivulet.control.ObservationPath
import dev.rivulet.control.PathFact
import dev.rivulet.control.PathObservation
import dev.rivulet.control.RuntimeState
import dev.rivulet.control.TimelineEntry
import java.util.Locale
import kotlin.math.roundToLong

/**
 * What the insight page is built from: the network, the nodes and the services, each with its
 * way in legs against its reference, failures, events. The Apple apps' `HomeLayers` and
 * `InsightPage` (`apps/macos/Sources/RivuletKit/Logic/`), in the same terms; the kernel
 * infers, this only arranges.
 */
object Insight {
    /** What the page reads from the kernel, every few seconds while it shows. */
    data class Input(
        val info: DaemonInfo? = null,
        val runtime: RuntimeState? = null,
        /** The last latency test of each group member. */
        val latency: Map<String, LatencyResult> = emptyMap(),
        val roles: Map<String, Catalog.Role> = emptyMap(),
        val observations: List<PathObservation> = emptyList(),
        val outbounds: InsightOutbounds? = null,
        val services: InsightServices? = null,
        val findings: InsightFindings? = null,
        val timeline: List<TimelineEntry> = emptyList(),
        val nowMs: Long = System.currentTimeMillis(),
        /** The networks the kernel knows (`network.list`), by identifier, for their names now. */
        val networks: Map<String, NetworkIdentity> = emptyMap(),
        val unavailable: String? = null,
        /** The kernel's conclusions that hold (`conclusions.list`). */
        val conclusions: List<Conclusion> = emptyList(),
    ) {
        /** The same without the inferences: no findings, no states they put on outbounds and
         * services, no finding events on the timeline (the Apple apps' `factsOnly`). */
        val factsOnly: Input
            get() = copy(
                findings = null,
                outbounds = outbounds?.let { o -> o.copy(outbounds = o.outbounds.map { it.copy(states = null) }) },
                services = services?.let { s -> s.copy(rows = s.rows.map { it.copy(states = null, slowerStages = null) }) },
                timeline = timeline.filter {
                    val p = it.event.payload
                    p !is Event.Payload.InsightFindingStarted && p !is Event.Payload.InsightFindingEnded
                },
            )
    }

    // MARK: Measures

    /** A median against its reference: what a bar with a tick draws. */
    data class Measure(
        val median: Double,
        val p90: Double? = null,
        val reference: Double? = null,
        val referenceP90: Double? = null,
    ) {
        companion object {
            fun of(s: InsightOutboundStage) = Measure(s.medianMs, s.p90Ms, s.reference?.medianMs, s.reference?.p90Ms)
            fun of(s: InsightStageSummary) = Measure(s.medianMs, s.p90Ms, s.reference?.medianMs, s.reference?.p90Ms)
        }
    }

    // MARK: Chains

    /** A leg of the way from this device to a site. */
    enum class Leg {
        /** The local network: direct connecting on it. */
        Local,

        /** From the local network to the node. */
        Node,

        /** From the node to the site (the kernel's estimate). */
        Site,

        /** From the local network to the site, going direct. */
        DirectSite;

        val title: String
            get() = when (this) {
                Local -> tr(S.local_network)
                Node -> Phrase.stage("node_rtt")
                Site -> Phrase.stage("site")
                DirectSite -> tr(S.to_site)
            }
    }

    data class Part(val leg: Leg, val ms: Double, val note: String, val slower: Boolean)

    /** The way to a network, a node or a site in legs: each layer's is the one above with a leg
     * added. A leg without a figure is left out. */
    data class Chain(val parts: List<Part>, val reference: Double? = null, val slower: Boolean = false) {
        val total: Double get() = parts.sumOf { it.ms }
    }

    /** Failures against the usual rate: the figure of a way whose problem is failing, not being slow. */
    data class Failing(val failed: Long, val flows: Long, val usual: Double?) {
        val rate: Double get() = if (flows == 0L) 0.0 else failed.toDouble() / flows

        /** `38%`, as the figure shows it. */
        val figure: String get() = percent(rate)

        /** `失败 3/8，平常 6%`. */
        val help: String get() = tr(S.failure_ratio, failed, flows) + (usual?.let { tr(S.usual_comparison, percent(it)) } ?: "")
    }

    fun percent(f: Double): String = when {
        f >= 0.995 -> "100%"
        f > 0 && f < 0.01 -> "<1%"
        else -> "${(f * 100).roundToLong()}%"
    }

    /** `236 ms`, `8.4 ms`: a figure in milliseconds, one decimal under 10. */
    fun ms(value: Double): String = when {
        !value.isFinite() || value < 0 -> "—"
        value < 0.05 -> Format.ms(1, 0)
        value < 9.95 -> String.format(dev.rivulet.app.Language.locale, "%.1f ${Format.millis}", value)
        else -> "${value.roundToLong()} ${Format.millis}"
    }

    /** What to show for a way failing more: its failures, unless it is slower too, when
     * the time stays the figure. */
    fun failing(states: List<InsightState>, failed: Long, flows: Long, usual: Double?): Failing? {
        if (InsightState.Slower in states || InsightState.FailingMore !in states || flows <= 0) return null
        return Failing(failed, flows, usual)
    }

    /** Match the denominator of the displayed flow count, including healthy paths. */
    fun failing(rows: List<InsightRow>): Failing? {
        val states = union(rows.map { it.states.orEmpty() })
        val flows = rows.sumOf { it.counts.flows }
        val known = rows.filter { it.referenceFailureRate != null }
        val knownFlows = known.sumOf { it.counts.flows }
        val usual = if (knownFlows == 0L || knownFlows != flows) null else known.sumOf { (it.referenceFailureRate ?: 0.0) * it.counts.flows } / knownFlows
        return failing(states, rows.sumOf { it.counts.failed }, flows, usual)
    }

    /** An outbound's failures, when it is what fails. */
    fun failing(o: InsightOutbound?): Failing? = o?.let { failing(it.states.orEmpty(), it.failed, it.ended, it.referenceFailureRate) }

    /** The local leg: direct connecting on this network, slower when the findings put connecting there. */
    fun localPart(n: NetworkSummary): Part? = n.direct?.let { Part(Leg.Local, it.median, tr(S.direct_connection), n.connectSlower) }

    /** A round trip [whole] ms long that crosses the local network: the local leg, then the rest
     * as [leg]. Without a local leg all of it is [leg]; one no shorter than the round trip is all
     * there is, cut to it. */
    fun through(local: Part?, whole: Double, leg: Leg, what: String, source: String? = null, slower: Boolean): List<Part> {
        val from = source?.let { tr(S.source_suffix, it) } ?: ""
        if (local == null) return listOf(Part(leg, whole, what + from, slower))
        if (local.ms >= whole) return listOf(Part(Leg.Local, whole, tr(S.no_longer_than_local, what, ms(whole), from), local.slower || slower))
        return listOf(local, Part(leg, whole - local.ms, tr(S.excluding_local, what, ms(whole), from), slower))
    }

    // MARK: Network

    /** How a family does on this network. */
    sealed interface Family {
        data object Ok : Family

        /** Unreachable; [remembered] when the kernel brought it back from an earlier visit. */
        data class Unreachable(val remembered: Boolean) : Family

        /** Unreachable, and the kernel connects another way: a neutral mark. */
        data object Handled : Family

        data object Unused : Family
    }

    data class NetworkSummary(
        val name: String? = null,
        val kind: NetworkKind? = null,
        val ipv4: Family = Family.Unused,
        val ipv6: Family = Family.Unused,
        /** Direct TCP connecting, against its reference. */
        val direct: Measure? = null,
        val states: List<InsightState> = emptyList(),
        val slowerStages: List<InsightStage> = emptyList(),
        /** Direct's share of all bytes; null without traffic. */
        val share: Double? = null,
        val tcpFlows: Long = 0,
        val udpFlows: Long = 0,
        /** The network sends everything to a login page first. */
        val portal: Portal? = null,
    ) {
        val connectSlower: Boolean get() = states.isNotEmpty() && InsightStage.Connect in slowerStages
        val chain: Chain? get() = localPart(this)?.let { Chain(listOf(it), direct?.reference) }
    }

    /** A captive portal on the network, with its login page when the kernel knows it. */
    data class Portal(val url: String?)

    /** The network's captive portal, if the kernel concluded one. */
    fun portal(input: Input): Portal? = input.observations.firstNotNullOfOrNull { o ->
        val f = o.fact
        if (f is PathFact.CaptivePortal && o.path is ObservationPath.Direct) Portal(f.portal) else null
    }

    private fun bytes(o: InsightOutbound): Long = o.tcp.upBytes + o.tcp.downBytes + o.udp.upBytes + o.udp.downBytes

    /** Bytes through every outbound but block: what shares are of. */
    fun allBytes(input: Input): Long = input.outbounds?.outbounds.orEmpty().filter { input.roles[it.outbound] != Catalog.Role.Block }.sumOf(::bytes)

    fun network(input: Input): NetworkSummary {
        val id = input.info?.network
        val rows = input.services?.rows.orEmpty()
        fun used(family: InsightFamily) = rows.any { it.key.family == family && it.counts.flows > it.counts.failed }
        val v6Down = input.observations.firstOrNull { it.fact == PathFact.Ipv6Unreachable && it.path is ObservationPath.Direct }
        val handled = input.conclusions.any {
            it.kind == ConclusionKind.Ipv6Unreachable && it.`object`.kind == ConclusionObjectKind.Network &&
                it.`object`.name == id?.id && it.level == ConclusionLevel.Handled
        }
        val ipv6 = when {
            handled -> Family.Handled
            v6Down != null -> Family.Unreachable(v6Down.remembered == true)
            used(InsightFamily.Ipv6) -> Family.Ok
            else -> Family.Unused
        }
        val directs = input.outbounds?.outbounds.orEmpty().filter { input.roles[it.outbound] == Catalog.Role.Direct }
        val local = input.findings?.findings.orEmpty().filter { it.cause?.kind == InsightCauseKind.LocalNetwork }
        val total = allBytes(input)
        return NetworkSummary(
            name = id?.let(NetworkText::name), kind = id?.kind, ipv4 = if (used(InsightFamily.Ipv4)) Family.Ok else Family.Unused, ipv6 = ipv6,
            direct = directs.firstOrNull()?.connect?.let(Measure::of), states = union(local.map { it.states }),
            slowerStages = unionStages(local.mapNotNull { it.slowerStages }),
            share = if (total == 0L) null else directs.sumOf(::bytes).toDouble() / total,
            tcpFlows = directs.sumOf { it.tcp.flows }, udpFlows = directs.sumOf { it.udp.flows },
            portal = portal(input),
        )
    }

    // MARK: Nodes

    /** Where a round trip comes from. */
    sealed interface RttSource {
        data object Session : RttSource
        data object Connect : RttSource
        data class Probe(val testedAtMs: Long) : RttSource
        data object Unseen : RttSource
    }

    fun source(o: InsightOutbound?): RttSource = when (o?.rttSource) {
        InsightRttSource.Session -> RttSource.Session
        InsightRttSource.Connect -> RttSource.Connect
        else -> RttSource.Unseen
    }

    /** The way to a node: the local leg, then the rest of its round trip. */
    fun chain(rtt: Measure?, source: RttSource, local: Part?, slower: Boolean, input: Input): Chain? {
        rtt ?: return null
        val from = when (source) {
            RttSource.Session -> tr(S.session)
            RttSource.Connect -> Phrase.stage("connect")
            is RttSource.Probe -> tr(S.latency_test) + Format.ago(source.testedAtMs, input.nowMs)
            RttSource.Unseen -> null
        }
        return Chain(through(local, rtt.median, Leg.Node, tr(S.round_trip_label), from, slower), rtt.reference)
    }

    // MARK: Services

    /** The way to a service's site. Through a node: the local leg, the rest of the round trip to
     * the node, then the node to the site; direct: the local leg, then the rest of connecting to
     * the site. A slower stage marks its leg; being slower where no leg shows it marks the whole
     * way. A proxy requires both a measured node RTT and a site leg. */
    fun chain(r: InsightRow, direct: Boolean, local: Part?, problem: Boolean, input: Input): Chain? {
        fun stage(s: InsightStage) = r.stages.firstOrNull { it.stage == s }?.let(Measure::of)
        val slower = r.slowerStages.orEmpty().toSet()
        val parts = mutableListOf<Part>()
        val references = mutableListOf<Double?>()
        if (direct) {
            val connect = stage(InsightStage.Connect) ?: return null
            parts += through(local, connect.median, Leg.DirectSite, tr(S.direct_connection), slower = InsightStage.Connect in slower)
            references += connect.reference
        } else {
            val nodeSlower = InsightStage.NodeRtt in slower || InsightStage.Connect in slower
            val node = stage(InsightStage.NodeRtt)
            if (node != null) {
                parts += through(local, node.median, Leg.Node, tr(S.round_trip_to_node), slower = nodeSlower)
                references += node.reference
            } else {
                val (m, from) = nodeRtt(r.key.outbound, input) ?: return null
                parts += through(local, m.median, Leg.Node, tr(S.round_trip_to_node), from, nodeSlower)
                references += m.reference
            }
            val site = stage(InsightStage.Site) ?: return null
            parts += Part(Leg.Site, site.median, tr(S.estimate), InsightStage.Site in slower)
            references += site.reference
        }
        if (parts.isEmpty()) return null
        val reference = if (references.isEmpty() || references.any { it == null }) null else references.sumOf { it ?: 0.0 }
        return Chain(parts, reference, problem && parts.none { it.slower })
    }

    /** The node's measured RTT on this network. A test URL is a different destination. */
    fun nodeRtt(outbound: String?, input: Input): Pair<Measure, String>? {
        outbound ?: return null
        val rtt = input.outbounds?.outbounds?.firstOrNull { it.outbound == outbound }?.nodeRtt ?: return null
        return Measure.of(rtt) to tr(S.node_s_own_connection)
    }

    // MARK: States

    fun union(lists: List<List<InsightState>>): List<InsightState> {
        val all = lists.flatten().toSet()
        return listOf(InsightState.Slower, InsightState.FailingMore, InsightState.Lossy).filter { it in all }
    }

    fun unionStages(lists: List<List<InsightStage>>): List<InsightStage> {
        val all = lists.flatten().toSet()
        return listOf(InsightStage.Resolve, InsightStage.Connect, InsightStage.Tls, InsightStage.NodeRtt, InsightStage.Site, InsightStage.FirstDownload).filter { it in all }
    }

    /** A historical identifier can have the same spelling as a domain. */
    fun siteRows(rows: List<InsightRow>) = rows.filter { it.key.name != null && it.key.kind != InsightSubjectKind.Other }
        .groupBy { it.key.kind to requireNotNull(it.key.name) }

    private fun busiest(rows: List<InsightRow>): InsightRow = rows.maxBy { it.counts.flows }

    /** Prefer a slow path, then any affected one, then the busiest. */
    fun shownRow(rows: List<InsightRow>): InsightRow? =
        primaryRow(rows.filter { InsightState.Slower in it.states.orEmpty() })
            ?: primaryRow(rows.filter { !it.states.isNullOrEmpty() }) ?: primaryRow(rows)

    /** Rank outbounds across both families and transports before choosing one aggregate. */
    fun primaryRow(rows: List<InsightRow>): InsightRow? =
        rows.filter { it.key.outbound != null }.groupBy { it.key.outbound!! }
            .maxWithOrNull(compareBy<Map.Entry<String, List<InsightRow>>> { e -> e.value.sumOf { it.counts.flows } }.thenByDescending { it.key })
            ?.value?.let(::busiest)
}

/** A network's name for people, the one place the app words it: the name the
 * user gave, its Wi-Fi name, or its kind and gateway in the app's words. The macOS app's
 * `NetworkNames`. */
object NetworkText {
    /** `家里`, `home-5g`, `Wi-Fi · 192.168.1.1`, `有线 · 192.168.1.1`, `蜂窝`; another kind of
     * interface by the kernel's name (its interface). */
    fun name(n: NetworkIdentity): String {
        when (n.nameSource) {
            NetworkNameSource.User, NetworkNameSource.Wifi -> return n.name
            else -> Unit
        }
        val kind = when (n.kind) {
            NetworkKind.Wifi -> "Wi-Fi"
            NetworkKind.Wired -> tr(S.ethernet)
            NetworkKind.Cellular -> return tr(S.mobile)
            else -> return n.name
        }
        return n.gateway?.let { "$kind · $it" } ?: kind
    }

    /** The name the user gave, to edit. */
    fun userName(n: NetworkIdentity): String? = if (n.nameSource == NetworkNameSource.User) n.name else null

    /** What the network is called without the user's name: its Wi-Fi name or the derived one. */
    fun fallback(n: NetworkIdentity): String = n.wifiName?.ifEmpty { null } ?: name(n.copy(nameSource = NetworkNameSource.Derived))

    /** The menu item that drops the user's name, saying what the network goes back to; null without one. */
    fun restoreTitle(n: NetworkIdentity): String? = userName(n)?.let { tr(S.restore_named, fallback(n)) }

    /** The name of the network with identifier [id] among [networks], else [orElse]. */
    fun name(id: String, networks: Map<String, NetworkIdentity>, orElse: String): String = networks[id]?.let(::name) ?: orElse
}
