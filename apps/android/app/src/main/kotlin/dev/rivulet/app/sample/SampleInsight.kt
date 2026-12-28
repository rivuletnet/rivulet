package dev.rivulet.app.sample

import dev.rivulet.control.ComponentError
import dev.rivulet.control.ConfigChange
import dev.rivulet.control.DomainSource
import dev.rivulet.control.Event
import dev.rivulet.control.Flow
import dev.rivulet.control.FlowEndInfo
import dev.rivulet.control.FlowEndReason
import dev.rivulet.control.FlowList
import dev.rivulet.control.FlowRefusal
import dev.rivulet.control.FlowState
import dev.rivulet.control.FlowTiming
import dev.rivulet.control.FlowWait
import dev.rivulet.control.GroupSwitch
import dev.rivulet.control.GroupSwitchReason
import dev.rivulet.control.HistorySource
import dev.rivulet.control.InsightCarried
import dev.rivulet.control.InsightCause
import dev.rivulet.control.InsightCauseKind
import dev.rivulet.control.InsightCounts
import dev.rivulet.control.InsightEvidence
import dev.rivulet.control.InsightFamily
import dev.rivulet.control.InsightFinding
import dev.rivulet.control.InsightFindings
import dev.rivulet.control.InsightKey
import dev.rivulet.control.InsightOutbound
import dev.rivulet.control.InsightOutboundRoute
import dev.rivulet.control.InsightOutboundStage
import dev.rivulet.control.InsightOutbounds
import dev.rivulet.control.InsightReference
import dev.rivulet.control.InsightRow
import dev.rivulet.control.InsightRttSource
import dev.rivulet.control.InsightServices
import dev.rivulet.control.InsightStage
import dev.rivulet.control.InsightStageSummary
import dev.rivulet.control.InsightState
import dev.rivulet.control.InsightSubjectKind
import dev.rivulet.control.InsightTimeline
import dev.rivulet.control.Lifecycle
import dev.rivulet.control.LogEntry
import dev.rivulet.control.LogLevel
import dev.rivulet.control.LogList
import dev.rivulet.control.Methods
import dev.rivulet.control.Network
import dev.rivulet.control.NetworkChangeKind
import dev.rivulet.control.NetworkChanged
import dev.rivulet.control.NetworkIdentity
import dev.rivulet.control.NetworkKind
import dev.rivulet.control.ObservationPath
import dev.rivulet.control.Overlay
import dev.rivulet.control.PathFact
import dev.rivulet.control.PathObservation
import dev.rivulet.control.ProtocolObservation
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RejectCause
import dev.rivulet.control.RejectMethod
import dev.rivulet.control.RouteSummary
import dev.rivulet.control.RuleSetErrorKind
import dev.rivulet.control.RuleSetFailure
import dev.rivulet.control.RuleSetFallback
import dev.rivulet.control.Selection
import dev.rivulet.control.SiteKey
import dev.rivulet.control.TailscaleState
import dev.rivulet.control.TailscaleStatusUpdate
import dev.rivulet.control.TimelineEntry
import dev.rivulet.control.TimingStage
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/**
 * The insight page's, the connections list's and the logs page's sample data, as the macOS
 * App's `SampleHome`, `SampleConnections` and sample logs: the home network, the nodes and
 * services with their figures, connections to them with their timing, and log lines with their
 * events. [Case.Calm] is an ordinary hour; [Case.Failing] has a node failing more than usual,
 * IPv6 remembered unreachable, connections timing out or reset and errors in the log.
 */
object SampleInsight {
    enum class Case { Calm, Failing }

    val network = NetworkIdentity(
        id = "n-home", kind = NetworkKind.Wifi, name = "家里", nameSource = dev.rivulet.control.NetworkNameSource.User, wifiName = "home-5g", gateway = "192.168.1.1",
    )
    private const val MB = 1L shl 20

    /** What a site calls itself, of those whose home page the kernel has read. */
    private val names = mapOf("youtube.com" to "YouTube", "github.com" to "GitHub")

    fun site(domain: String) = SiteKey(key = domain, name = names[domain])

    private fun ref(median: Double?) =
        median?.let { InsightReference(medianMs = it, p10Ms = it * 0.7, p90Ms = it * 1.6, samples = 640.0) }

    private fun stage(median: Double, reference: Double?) = InsightOutboundStage(median, median * 1.7, ref(reference), 120)

    private fun carried(flows: Long, open: Long, up: Long, down: Long) = InsightCarried(down * MB, flows, open, up * MB)

    private val none = carried(0, 0, 0, 0)

    private fun outbound(
        tag: String, group: String?, tcp: InsightCarried = none, udp: InsightCarried = none, rtt: InsightOutboundStage? = null,
        source: InsightRttSource? = null, connect: InsightOutboundStage? = null, states: List<InsightState>? = null, failed: Long = 0,
    ) = InsightOutbound(
        connect = connect, ended = tcp.flows + udp.flows - tcp.open - udp.open, failed = failed, nodeRtt = rtt, outbound = tag,
        referenceFailureRate = 0.01, routes = listOf(InsightOutboundRoute(group, tcp, udp)), rttSource = source, states = states, tcp = tcp, udp = udp,
    )

    private fun service(
        name: String, via: String, flows: Long, stages: List<Triple<InsightStage, Double, Double?>>, failed: Long = 0,
        family: InsightFamily = InsightFamily.Ipv4, slower: List<InsightStage> = emptyList(), states: List<InsightState>? = null,
    ) = InsightRow(
        counts = InsightCounts(downloadedBytes = flows * 3 * MB, failed = failed, flows = flows, uploadedBytes = flows * MB / 4),
        domain = name, siteName = names[name], failureRate = failed.toDouble() / maxOf(flows, 1),
        key = InsightKey(family = family, kind = InsightSubjectKind.Domain, name = name, network = network.id, outbound = via, transport = Network.Tcp),
        referenceFailureRate = 0.01, slowerStages = slower.ifEmpty { null },
        stages = stages.map { (s, m, r) -> InsightStageSummary(m, m * 1.7, r?.let { ref(it) }, flows, s) }, states = states,
    )

    private fun finding(cause: InsightCause, states: List<InsightState>, slower: List<InsightStage>?, outbound: String, service: String, since: Long) = InsightFinding(
        cause = cause,
        evidence = listOf(
            InsightEvidence(
                failureRate = 0.2, flows = 120,
                key = InsightKey(family = InsightFamily.Ipv4, kind = InsightSubjectKind.Domain, name = service, network = network.id, outbound = outbound, transport = Network.Tcp),
                sinceMs = since, states = states,
            ),
        ),
        failureStages = if (InsightState.FailingMore in states) listOf(TimingStage.Connect) else null,
        network = network.id, sinceMs = since, slowerStages = slower, states = states, windowStartMs = since - 12 * 60_000,
    )

    /** The level the kernel gives an event on the timeline (its `event_level`). */
    private fun level(p: Event.Payload): dev.rivulet.control.ConclusionLevel = when (p) {
        is Event.Payload.GroupSwitched, is Event.Payload.MemoryReclaimed, is Event.Payload.SystemResumed -> dev.rivulet.control.ConclusionLevel.Handled
        is Event.Payload.NetworkChanged, is Event.Payload.ConfigApplied, is Event.Payload.SelectorChanged, is Event.Payload.ModeChanged ->
            dev.rivulet.control.ConclusionLevel.Passing
        else -> dev.rivulet.control.ConclusionLevel.RecordOnly
    }

    /** Every answer of [case] by method; the closed and refused flows under their own keys. */
    fun responses(case: Case, now: Long): Map<String, Any> {
        fun entry(minutesAgo: Double, payload: Event.Payload) = TimelineEntry(
            atMs = now - (minutesAgo * 60_000).toLong(), event = Event(payload), networkId = network.id, level = level(payload),
        )
        val direct = outbound("direct", null, tcp = carried(2_310, 41, 96, 1_480), udp = carried(380, 6, 12, 64), connect = stage(17.0, 18.0))
        val directServices = listOf(
            service("apple.com", "direct", 420, listOf(Triple(InsightStage.Connect, 18.0, 18.0), Triple(InsightStage.Tls, 22.0, 24.0), Triple(InsightStage.FirstDownload, 64.0, 70.0))),
            service("bilibili.com", "direct", 360, listOf(Triple(InsightStage.Connect, 16.0, 17.0), Triple(InsightStage.Tls, 20.0, 21.0), Triple(InsightStage.FirstDownload, 88.0, 92.0))),
        )
        val arrived = entry(52.0, Event.Payload.NetworkChanged(NetworkChanged(change = NetworkChangeKind.Started, network = network)))
        val applied = entry(21.0, Event.Payload.ConfigApplied(ConfigChange(actor = "Android App", generation = 52, source = HistorySource.Write)))
        val switched = entry(4.0, Event.Payload.GroupSwitched(GroupSwitch(group = "auto", member = "hk-naive", network = Network.Tcp, previous = "tokyo-naive", reason = GroupSwitchReason.Probe)))
        val outbounds: List<InsightOutbound>
        val rows: List<InsightRow>
        val findings: List<InsightFinding>
        val timeline: List<TimelineEntry>
        val observations: List<PathObservation>
        when (case) {
            Case.Calm -> {
                outbounds = listOf(
                    outbound("tokyo-naive", "proxy", tcp = carried(412, 18, 120, 1_720), rtt = stage(74.0, 74.0), source = InsightRttSource.Session, connect = stage(150.0, 150.0)),
                    outbound("tokyo-snell6", "udp", udp = carried(96, 4, 40, 210), rtt = stage(71.0, 70.0), source = InsightRttSource.Connect, connect = stage(72.0, 70.0)),
                    outbound("hk-naive", "auto", tcp = carried(120, 6, 30, 380), rtt = stage(44.0, 46.0), source = InsightRttSource.Session, connect = stage(90.0, 92.0)),
                    outbound("us-naive", null, tcp = carried(12, 0, 1, 14), rtt = stage(182.0, 176.0), source = InsightRttSource.Connect, connect = stage(184.0, 176.0)),
                    direct,
                )
                rows = listOf(
                    service("youtube.com", "tokyo-naive", 640, listOf(Triple(InsightStage.Connect, 152.0, 150.0), Triple(InsightStage.NodeRtt, 76.0, 74.0), Triple(InsightStage.Site, 12.0, 11.0), Triple(InsightStage.FirstDownload, 172.0, 170.0))),
                    service("github.com", "tokyo-naive", 380, listOf(Triple(InsightStage.Connect, 150.0, 148.0), Triple(InsightStage.NodeRtt, 75.0, 75.0), Triple(InsightStage.Site, 94.0, 92.0), Triple(InsightStage.FirstDownload, 300.0, 300.0))),
                    service("google.com", "hk-naive", 300, listOf(Triple(InsightStage.Connect, 90.0, 92.0), Triple(InsightStage.NodeRtt, 44.0, 46.0), Triple(InsightStage.Site, 8.0, 9.0), Triple(InsightStage.FirstDownload, 120.0, 118.0)), family = InsightFamily.Ipv6),
                ) + directServices
                findings = emptyList()
                timeline = listOf(arrived, applied, switched)
                observations = emptyList()
            }
            Case.Failing -> {
                outbounds = listOf(
                    outbound(
                        "tokyo-naive", "proxy", tcp = carried(220, 3, 20, 380), rtt = stage(118.0, 74.0), source = InsightRttSource.Session,
                        connect = stage(236.0, 150.0), states = listOf(InsightState.Slower),
                    ),
                    outbound(
                        "hk-naive", "auto", tcp = carried(160, 4, 20, 280), rtt = stage(46.0, 46.0), source = InsightRttSource.Connect, connect = stage(92.0, 92.0),
                        states = listOf(InsightState.FailingMore), failed = 46,
                    ),
                    outbound("tokyo-snell6", "udp", udp = carried(96, 4, 40, 210), rtt = stage(71.0, 70.0), source = InsightRttSource.Connect, connect = stage(72.0, 70.0)),
                    direct,
                )
                rows = listOf(
                    service(
                        "youtube.com", "tokyo-naive", 640, listOf(Triple(InsightStage.Connect, 236.0, 150.0), Triple(InsightStage.NodeRtt, 118.0, 74.0), Triple(InsightStage.Site, 12.0, 11.0), Triple(InsightStage.FirstDownload, 260.0, 170.0)),
                        slower = listOf(InsightStage.NodeRtt, InsightStage.Connect), states = listOf(InsightState.Slower),
                    ),
                    service(
                        "google.com", "hk-naive", 160, listOf(Triple(InsightStage.Connect, 92.0, 92.0), Triple(InsightStage.NodeRtt, 46.0, 46.0), Triple(InsightStage.Site, 9.0, 9.0), Triple(InsightStage.FirstDownload, 124.0, 118.0)),
                        failed = 46, states = listOf(InsightState.FailingMore),
                    ),
                    service("github.com", "tokyo-naive", 120, listOf(Triple(InsightStage.Connect, 230.0, 148.0), Triple(InsightStage.NodeRtt, 116.0, 75.0), Triple(InsightStage.Site, 96.0, 92.0), Triple(InsightStage.FirstDownload, 340.0, 300.0))),
                ) + directServices
                findings = listOf(
                    finding(InsightCause(kind = InsightCauseKind.Outbound, outbound = "tokyo-naive"), listOf(InsightState.Slower), listOf(InsightStage.NodeRtt, InsightStage.Connect), "tokyo-naive", "youtube.com", now - 6 * 60_000),
                    finding(InsightCause(kind = InsightCauseKind.Outbound, outbound = "hk-naive"), listOf(InsightState.FailingMore), null, "hk-naive", "google.com", now - 3 * 60_000),
                )
                timeline = listOf(
                    arrived, applied, entry(6.0, Event.Payload.InsightFindingStarted(findings[0])), switched,
                    entry(3.0, Event.Payload.InsightFindingStarted(findings[1])), entry(2.0, Event.Payload.ObservationAdded(quic(now))),
                )
                observations = listOf(
                    PathObservation(evidence = 6, fact = PathFact.Ipv6Unreachable, id = 1, path = ObservationPath.Direct(1), remembered = true, startedMs = now - 40 * 60_000),
                    quic(now),
                )
            }
        }
        return mapOf(
            Methods.insightOutbounds.name to InsightOutbounds(atMs = now, network = network.id, outbounds = outbounds),
            Methods.insightServices.name to InsightServices(network = network.id, rows = rows, sinceMs = now - 15 * 60_000, untilMs = now),
            Methods.insightFindings.name to InsightFindings(atMs = now, findings = findings),
            Methods.insightTimeline.name to InsightTimeline(entries = timeline, sinceMs = now - 3_600_000, untilMs = now),
            Methods.observationsList.name to observations,
        ) + connections(case, now) + (Methods.logsRead.name to logs(case, now))
    }

    /** QUIC going direct does not get through on the home network. */
    private fun quic(now: Long) = PathObservation(evidence = 4, fact = PathFact.QuicUnreachable, id = 2, lastEvidenceMs = now - 2 * 60_000, path = ObservationPath.Direct(1), startedMs = now - 2 * 60_000)

    /** Where the ended and the refused connections are kept among the answers. */
    const val CLOSED_KEY = "flows.list.closed"
    const val REJECTED_KEY = "flows.list.rejected"

    /** QUIC through a node that does not carry it: refused, and the app went on over TCP. */
    fun quicRefused(now: Long): Flow {
        val at = now - 40_000
        val why = "QUIC is unreachable through 'tokyo-naive' (observation 2)"
        return Flow(
            destination = "203.0.113.44:443", domain = "www.youtube.com", domainSource = DomainSource.Sniff, endedMs = at, generation = 52, id = 990, inbound = "tun-in",
            network = Network.Udp, networkId = network.id, process = BROWSER, registrableDomain = "youtube.com",
            rejection = FlowRefusal(cause = RejectCause.Observation, code = ReasonCode.RouteQuicUnreachable, method = RejectMethod.Default, params = mapOf("observation" to JsonPrimitive(2)), reason = why),
            route = RouteSummary(outbound = "tokyo-naive", reason = "final"), source = "172.19.0.1:56990", startedMs = at, state = FlowState.Rejected,
        )
    }

    // MARK: Connections

    /** A new connection through a node: resolving it, connecting, TLS, then the request. */
    fun timed(rtt: Double, site: Double, resolve: Double? = 6.4): FlowTiming {
        val connect = rtt * 1.02
        val tls = rtt * 1.08
        val handoff = (resolve ?: 0.0) + connect + tls + 1.6
        return FlowTiming(
            connectMs = connect, firstDownloadMs = handoff + rtt + site + 2.1, handoffMs = handoff, nodeRttMs = rtt, resolveMs = resolve,
            siteEstimated = true, siteMs = site, tlsMs = tls,
            wait = FlowWait(routingMs = 1.6, dnsMs = resolve, nodeMs = connect + tls + rtt, siteMs = site + 2.1),
        )
    }

    /** One over a session the node already had. */
    fun reused(rtt: Double, site: Double) = FlowTiming(
        firstDownloadMs = rtt + site + 1.4, handoffMs = 0.3, nodeRttMs = rtt, reused = true, siteEstimated = true, siteMs = site,
        wait = FlowWait(nodeMs = rtt, siteMs = site + 1.4),
    )

    /** Going direct: resolving, connecting to the site. */
    fun direct(connect: Double, first: Double?, resolve: Double? = 4.8) =
        ((resolve ?: 0.0) + connect + 0.4).let { handoff ->
            FlowTiming(
                connectMs = connect, firstDownloadMs = first, handoffMs = handoff, resolveMs = resolve,
                wait = FlowWait(routingMs = 0.4, dnsMs = resolve, siteMs = connect, processingMs = first?.minus(handoff)),
            )
        }

    private data class Sample(
        val id: Long, val host: String, val site: String?, val outbound: String, val group: String?, val down: Long = 0, val up: Long = 0,
        val minutesAgo: Double, val port: Int = 443, val network: Network = Network.Tcp, val timing: FlowTiming? = null,
        val ended: Double? = null, val end: FlowEndReason = FlowEndReason.Completed, val code: ReasonCode? = null,
        val params: Map<String, JsonElement>? = null, val error: String? = null, val factKeys: List<String>? = null,
    )

    private const val BROWSER = "com.android.chrome"

    /** What a long download through a node did: a bulk run with stalls and a slowdown, its TCP
     * path (the macOS sample's). */
    private val BULK = dev.rivulet.control.FlowTransfer(
        down = dev.rivulet.control.FlowTransferDirection(
            bulkMs = 41_000, peakBps = 96_000_000, rateBps = 61_000_000,
            slowdown = dev.rivulet.control.FlowRateDrop(afterBps = 9_800_000, beforeBps = 62_000_000, durationMs = 4_200), stallMs = 2_600, stalls = 2,
        ),
        path = dev.rivulet.control.FlowTransferPath(
            baseRttMs = 71.2, inOutOfOrder = 38, inSegments = 21_840, outRetransmitted = 3, outSegments = 1_204, queueMs = 23.5, rttMs = 94.7,
            source = dev.rivulet.control.FlowPathSource.Tcp,
        ),
        up = dev.rivulet.control.FlowTransferDirection(bulkMs = 3_000, rateBps = 2_400_000),
    )

    private fun connections(case: Case, now: Long): Map<String, Any> {
        var active = listOf(
            Sample(500, "rr4---sn-ogul7n7s.googlevideo.com", "youtube.com", "tokyo-naive", "proxy", 4_620_000, 52_000, 3.2, timing = timed(76.0, 12.0)),
            // Routing waited on DNS for a rule set by address.
            Sample(501, "upos-sz-mirrorali.bilivideo.com", "bilibili.com", "direct", null, 2_140_000, 21_000, 6.0,
                timing = direct(17.0, 92.0).copy(routingMs = 3.4, routeDnsMs = 2.6)),
            Sample(502, "github.com", "github.com", "tokyo-naive", "proxy", 238_000, 12_400, 1.1, timing = reused(75.0, 94.0),
                factKeys = listOf("groups.proxy.selected", "nodes.tokyo-naive.resolver", "nodes.tokyo-naive.server.port")),
            Sample(503, "gateway.icloud.com", "apple.com", "direct", null, 36_000, 118_000, 12.0, timing = direct(18.0, 66.0)),
            Sample(504, "www.youtube.com", "youtube.com", "tokyo-naive", "proxy", 18_000, 3_100, 3.4, timing = reused(74.0, 11.0)),
            Sample(505, "www.google.com", "google.com", "hk-naive", "auto", minutesAgo = 0.6, timing = timed(44.0, 8.0)),
            Sample(506, "avatars.githubusercontent.com", "github.com", "tokyo-naive", "proxy", minutesAgo = 1.0, timing = reused(75.0, 90.0)),
            Sample(507, "time.android.com", null, "tokyo-snell6", "udp", minutesAgo = 0.4, port = 123, network = Network.Udp),
            Sample(508, "i.ytimg.com", "youtube.com", "tokyo-naive", "proxy", minutesAgo = 3.1, timing = reused(74.0, 13.0)),
            Sample(509, "i.ytimg.com", "youtube.com", "tokyo-naive", "proxy", minutesAgo = 3.0, timing = reused(74.0, 12.0)),
        )
        val reset = mapOf<String, JsonElement>("peer" to JsonPrimitive("remote"), "side" to JsonPrimitive("download"), "io_kind" to JsonPrimitive("connection reset"))
        var ended = listOf(
            Sample(600, "i.ytimg.com", "youtube.com", "tokyo-naive", "proxy", 1_840_000, 12_000, 4.0, timing = timed(74.0, 12.0), ended = 1.5),
            Sample(601, "api.bilibili.com", "bilibili.com", "direct", null, 42_000, 8_000, 5.0, timing = direct(16.0, 88.0), ended = 2.4),
            Sample(602, "configuration.apple.com", "apple.com", "direct", null, 210_000, 4_000, 9.0, timing = direct(18.0, 64.0), ended = 6.0),
        )
        var refused = listOf(Triple(700L, "ads.example.com", 1.2))
        if (case == Case.Failing) {
            active = active.take(6)
            ended = ended + listOf(
                Sample(
                    610, "www.google.com", "google.com", "hk-naive", "auto", minutesAgo = 0.8, timing = FlowTiming(failedStage = TimingStage.Connect, resolveMs = 5.2),
                    ended = 0.7, end = FlowEndReason.Error, code = ReasonCode.OutboundTimeout,
                ),
                Sample(
                    611, "play.google.com", "google.com", "hk-naive", "auto", minutesAgo = 1.1, timing = FlowTiming(failedStage = TimingStage.Connect, resolveMs = 4.9),
                    ended = 1.0, end = FlowEndReason.Error, code = ReasonCode.OutboundTimeout,
                ),
                Sample(
                    612, "github.com", "github.com", "tokyo-naive", "proxy", 1_200, 900, 3.6,
                    timing = FlowTiming(connectMs = 118.0, failedStage = TimingStage.Confirm, handoffMs = 262.0, nodeRttMs = 117.0, resolveMs = 6.1, tlsMs = 124.0),
                    ended = 3.5, end = FlowEndReason.Error, code = ReasonCode.FlowRelayFailed, params = reset, error = "remote download: connection reset",
                ),
                Sample(
                    613, "upos-sz-mirrorali.bilivideo.com", "bilibili.com", "direct", null, 9_800_000, 64_000, 8.0, timing = direct(17.0, 90.0),
                    ended = 4.2, end = FlowEndReason.Error, code = ReasonCode.FlowRelayFailed, params = reset,
                ),
            )
            refused = refused + listOf(Triple(701L, "tracker.example.net", 2.8))
        }

        fun flow(f: Sample): Flow {
            val started = now - (f.minutesAgo * 60_000).toLong()
            val endedMs = f.ended?.let { now - (it * 60_000).toLong() }
            val registrable = f.host.split('.').takeLast(2).joinToString(".")
            // One that failed to connect carried nothing.
            val carried = f.timing?.failedStage != TimingStage.Connect
            return Flow(
                destination = "203.0.113.${f.id % 200}:${f.port}", domain = f.host, domainSource = DomainSource.Request,
                downloadRate = if (endedMs == null) f.down else 0, downloadedBytes = if (carried) f.down * maxOf(1, (f.minutesAgo * 20).toLong()) + 24_000 else 0,
                end = endedMs?.let { FlowEndInfo(code = f.code, error = f.error, params = f.params, reason = f.end) },
                destinationFamily = endedMs?.let { InsightFamily.Ipv4 }, endedMs = endedMs, generation = 52, id = f.id, inbound = "tun-in", network = f.network, networkId = network.id,
                app = BROWSER, process = BROWSER, registrableDomain = registrable,
                transfer = when (f.id) {
                    500L if case == Case.Failing -> dev.rivulet.control.FlowTransfer(down = dev.rivulet.control.FlowTransferDirection(
                        slowdown = dev.rivulet.control.FlowRateDrop(afterBps = 1_200_000, beforeBps = 32_000_000, durationMs = 7000)))
                    600L if case == Case.Failing -> dev.rivulet.control.FlowTransfer(up = dev.rivulet.control.FlowTransferDirection(stalls = 2, stallMs = 9000))
                    600L -> BULK
                    else -> null
                },
                route = RouteSummary(
                    factKeys = f.factKeys, outbound = f.outbound, reason = when (f.group) {
                        null -> "rule 5 (cn sites)"
                        "auto" -> "rule 10 (google)"
                        "udp" -> "rule 6 (udp)"
                        else -> "final"
                    },
                    selectors = f.group?.let { listOf(dev.rivulet.control.SelectorChoice(group = it, member = f.outbound)) }.orEmpty(),
                ),
                target = dev.rivulet.control.FlowTarget(host = f.host, key = registrable, kind = dev.rivulet.control.FlowTargetKind.Domain, site = site(f.site ?: registrable)), sniff = if (f.port == 443) ProtocolObservation(elapsedMs = 1, protocol = "tls") else null,
                source = "172.19.0.1:${51000 + f.id}", startedMs = started, state = if (endedMs == null) FlowState.Established else FlowState.Closed,
                timing = f.timing, uploadRate = if (endedMs == null) f.up else 0, uploadedBytes = if (carried) f.up * maxOf(1, (f.minutesAgo * 20).toLong()) + 6_000 else 0,
            )
        }
        val rejected = refused.map { (id, host, ago) ->
            val at = now - (ago * 60_000).toLong()
            Flow(
                destination = "203.0.113.90:443", domain = host, domainSource = DomainSource.Request, endedMs = at, generation = 52, id = id, inbound = "tun-in",
                network = Network.Tcp, networkId = network.id, process = BROWSER, registrableDomain = host.split('.').takeLast(2).joinToString("."),
                rejection = FlowRefusal(
                    cause = RejectCause.Rule, code = ReasonCode.RouteRuleRejected, method = RejectMethod.Default,
                    params = mapOf("rule" to JsonPrimitive(3), "rule_name" to JsonPrimitive("ads")), reason = "rule 4 (ads)",
                ),
                route = RouteSummary(outbound = "", reason = "rule 4 (ads)"), source = "172.19.0.1:${56000 + id}", startedMs = at, state = FlowState.Rejected,
            )
        }
        val open = active.map(::flow)
        val closed = ended.map(::flow)
        return mapOf(
            Methods.flowsList.name to FlowList(flows = open, total = open.size.toLong()),
            CLOSED_KEY to FlowList(flows = closed, total = closed.size.toLong()),
            REJECTED_KEY to FlowList(flows = rejected + quicRefused(now), total = rejected.size + 1L),
        )
    }

    // MARK: Logs

    private fun logs(case: Case, now: Long): LogList {
        val overlay = Overlay(actor = "Android App", createdAtMs = now - 8 * 60_000, id = 3, note = "example.org 临时直连", ops = JsonArray(emptyList()))
        val lines = mutableListOf<Triple<LogLevel, String, Event.Payload?>>(
            Triple(LogLevel.Info, "rivulet 0.0.0 started: generation 52", Event.Payload.Lifecycle(Lifecycle.Started(build = "0.0.0", config = "config/config.jsonc", generation = 52))),
            Triple(LogLevel.Info, "config applied: generation 52 (startup)", Event.Payload.ConfigApplied(ConfigChange(generation = 52, source = HistorySource.Startup))),
            Triple(LogLevel.Info, "network: home-5g", Event.Payload.NetworkChanged(NetworkChanged(change = NetworkChangeKind.Started, network = network))),
            Triple(LogLevel.Info, "tailscale ts: running, 10 peers", Event.Payload.TailscaleStatus(TailscaleStatusUpdate(name = "ts", state = TailscaleState.Running))),
            Triple(
                LogLevel.Warn, "rule set 'ads' not updated (connect: connection refused); keeping the cached version, retrying later",
                Event.Payload.RuleSetFailed(
                    RuleSetFailure(category = RuleSetErrorKind.Connect, error = "connect: connection refused", fallback = RuleSetFallback.Cached, name = "ads"),
                ),
            ),
            Triple(LogLevel.Info, "selector proxy: tokyo-naive", Event.Payload.SelectorChanged(Selection(group = "proxy", member = "tokyo-naive"))),
            Triple(LogLevel.Info, "overlay 3 added by Android App: example.org 临时直连", Event.Payload.OverlayAdded(overlay)),
            Triple(LogLevel.Info, "group auto: tokyo-naive -> hk-naive (probe)", Event.Payload.GroupSwitched(GroupSwitch(group = "auto", member = "hk-naive", network = Network.Tcp, previous = "tokyo-naive", reason = GroupSwitchReason.Probe))),
            Triple(LogLevel.Info, "control: HTTP port 9090: address in use; keeping the current certificate", null),
        )
        if (case == Case.Failing) {
            val timeout = Event.Payload.ComponentError(ComponentError(category = "timeout", code = ReasonCode.OutboundTimeout, message = "connect: timed out", name = "hk-naive", target = "www.google.com:443"))
            repeat(3) { lines += Triple(LogLevel.Error, "hk-naive: connect www.google.com:443: timed out", timeout) }
            lines += Triple(LogLevel.Warn, "insight: hk-naive failing more", Event.Payload.InsightFindingStarted(
                finding(InsightCause(kind = InsightCauseKind.Outbound, outbound = "hk-naive"), listOf(InsightState.FailingMore), null, "hk-naive", "google.com", now - 3 * 60_000),
            ))
            lines += Triple(LogLevel.Warn, "direct: ipv6 unreachable on n-home (remembered)", Event.Payload.ObservationAdded(
                PathObservation(evidence = 6, fact = PathFact.Ipv6Unreachable, id = 1, path = ObservationPath.Direct(1), remembered = true, startedMs = now - 40 * 60_000),
            ))
            lines += Triple(LogLevel.Warn, "direct: quic unreachable on n-home", Event.Payload.ObservationAdded(quic(now)))
        }
        return LogList(
            capacity = 1000,
            entries = lines.mapIndexed { i, (level, message, payload) ->
                LogEntry(event = payload?.let(::Event), level = level, message = message, seq = i + 1L, timeMs = now - (lines.size - i) * 95_000L)
            },
            level = LogLevel.Info,
        )
    }
}
