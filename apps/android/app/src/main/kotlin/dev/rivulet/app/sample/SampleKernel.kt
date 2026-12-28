package dev.rivulet.app.sample

import dev.rivulet.app.logic.HostPort
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.Reroute
import dev.rivulet.app.logic.SingleNode
import dev.rivulet.app.logic.Traffic
import dev.rivulet.app.logic.failed
import dev.rivulet.app.logic.usingCache
import dev.rivulet.app.logic.pretty
import dev.rivulet.control.CaptureActual
import dev.rivulet.control.CaptureSettings
import dev.rivulet.control.CaptureStatus
import dev.rivulet.control.Change
import dev.rivulet.control.ComponentKind
import dev.rivulet.control.ConfigFact
import dev.rivulet.control.ConfigFacts
import dev.rivulet.control.ConfigPage
import dev.rivulet.control.ConfigQuery
import dev.rivulet.control.ConfigView
import dev.rivulet.control.ConnectionStatus
import dev.rivulet.control.DaemonInfo
import dev.rivulet.control.DomainSource
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.EventKind
import dev.rivulet.control.FactDocument
import dev.rivulet.control.FactInference
import dev.rivulet.control.FactLocation
import dev.rivulet.control.FactScope
import dev.rivulet.control.FactSource
import dev.rivulet.control.FactStatus
import dev.rivulet.control.FactValue
import dev.rivulet.control.FileLayer
import dev.rivulet.control.FindingLevel
import dev.rivulet.control.Flow
import dev.rivulet.control.FlowList
import dev.rivulet.control.FlowOrigin
import dev.rivulet.control.FlowOriginKind
import dev.rivulet.control.FlowPage
import dev.rivulet.control.FlowScope
import dev.rivulet.control.FlowSort
import dev.rivulet.control.FlowTarget
import dev.rivulet.control.FlowTargetKind
import dev.rivulet.control.GroupKind
import dev.rivulet.control.GroupStatus
import dev.rivulet.control.HistoryChange
import dev.rivulet.control.HistoryChanges
import dev.rivulet.control.HistoryEntry
import dev.rivulet.control.HistoryKind
import dev.rivulet.control.HistorySource
import dev.rivulet.control.HistoryVerb
import dev.rivulet.control.HitCount
import dev.rivulet.control.InsightCondition
import dev.rivulet.control.InsightMeasure
import dev.rivulet.control.InsightSiteDetail
import dev.rivulet.control.InsightSiteOutbound
import dev.rivulet.control.InsightSiteQuery
import dev.rivulet.control.KernelConnection
import dev.rivulet.control.KernelSignal
import dev.rivulet.control.LatencyError
import dev.rivulet.control.LatencyErrorKind
import dev.rivulet.control.LatencyResult
import dev.rivulet.control.LatencySegments
import dev.rivulet.control.LogEntry
import dev.rivulet.control.LogLevel
import dev.rivulet.control.LogList
import dev.rivulet.control.ManagedFailure
import dev.rivulet.control.ManagedPending
import dev.rivulet.control.ManagedStatus
import dev.rivulet.control.Methods
import dev.rivulet.control.Mode
import dev.rivulet.control.NameChange
import dev.rivulet.control.Network
import dev.rivulet.control.Notice
import dev.rivulet.control.OutboundStats
import dev.rivulet.control.Overlay
import dev.rivulet.control.OverlayAdded
import dev.rivulet.control.OverlaySummary
import dev.rivulet.control.Plan
import dev.rivulet.control.Preview
import dev.rivulet.control.ProcessEffect
import dev.rivulet.control.ProcessStep
import dev.rivulet.control.ProfileInfo
import dev.rivulet.control.ProfileLocation
import dev.rivulet.control.Reason
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RenameEffect
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RouteChange
import dev.rivulet.control.RouteHits
import dev.rivulet.control.RouteOutcome
import dev.rivulet.control.RoutePreview
import dev.rivulet.control.RouteSummary
import dev.rivulet.control.RpcException
import dev.rivulet.control.RpcMethod
import dev.rivulet.control.RuleFinding
import dev.rivulet.control.RuleHit
import dev.rivulet.control.RuleSetErrorKind
import dev.rivulet.control.RuleSetHit
import dev.rivulet.control.RuleSetItems
import dev.rivulet.control.RuleSetMatch
import dev.rivulet.control.RuleSetResult
import dev.rivulet.control.RuleSetStatus
import dev.rivulet.control.RuleSetType
import dev.rivulet.control.RuntimeState
import dev.rivulet.control.Selection
import dev.rivulet.control.SelectorChoice
import dev.rivulet.control.SkipReason
import dev.rivulet.control.SortEffect
import dev.rivulet.control.SortOrder
import dev.rivulet.control.Stats
import dev.rivulet.control.SubscriptionNode
import dev.rivulet.control.SubscriptionPreview
import dev.rivulet.control.SubscriptionPreviewResult
import dev.rivulet.control.SubscriptionSkipped
import dev.rivulet.control.SubscriptionStatus
import dev.rivulet.control.SubscriptionUpdate
import dev.rivulet.control.TaildropFile
import dev.rivulet.control.TaildropReceived
import dev.rivulet.control.TaildropSend
import dev.rivulet.control.TaildropSendStarted
import dev.rivulet.control.TaildropSendState
import dev.rivulet.control.TaildropSending
import dev.rivulet.control.TaildropStatus
import dev.rivulet.control.TaildropTake
import dev.rivulet.control.TaildropTaken
import dev.rivulet.control.TailscaleExitNode
import dev.rivulet.control.TailscaleNode
import dev.rivulet.control.TailscalePath
import dev.rivulet.control.TailscalePeer
import dev.rivulet.control.TailscalePing
import dev.rivulet.control.TailscalePingResult
import dev.rivulet.control.TailscalePortMapping
import dev.rivulet.control.TailscaleSetExitNode
import dev.rivulet.control.TailscaleState
import dev.rivulet.control.TailscaleStatus
import dev.rivulet.control.TrafficBytes
import dev.rivulet.control.TrafficContribution
import dev.rivulet.control.TrafficHistory
import dev.rivulet.control.TrafficMinute
import dev.rivulet.control.TrafficMinuteQuery
import dev.rivulet.control.TrafficPoint
import dev.rivulet.control.TrafficQuery
import dev.rivulet.control.TrafficResolution
import dev.rivulet.control.TrafficSample
import dev.rivulet.control.TrafficSlice
import dev.rivulet.control.TrafficSplit
import dev.rivulet.control.Update
import dev.rivulet.control.UserInfo
import dev.rivulet.control.Version
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.json
import dev.rivulet.control.long
import dev.rivulet.control.string
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow as KFlow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.serialization.builtins.serializer
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * A kernel that answers from canned data, for screenshots, tests and trying the app before
 * the real kernel is built in. The same data as the macOS App's `SampleKernel`; names and
 * addresses are placeholders. While it runs and traffic is subscribed it makes up a second
 * of traffic every second, so the home page moves.
 */
class SampleKernel(
    /** The kernel's configuration schema (`crates/config/schema/config.json`). */
    private val schema: JsonElement = JsonNull,
    private val now: Long = System.currentTimeMillis(),
    /** Makes up traffic every second while running; off for tests. */
    private val scope: CoroutineScope? = null,
) : KernelConnection {
    private val events = Channel<KernelSignal>(256, BufferOverflow.DROP_OLDEST)
    override val signals: KFlow<KernelSignal> = events.receiveAsFlow()
    private val lock = Any()
    private val responses: MutableMap<String, Any> = (
        responses(now) + SampleInsight.responses(SampleInsight.Case.Calm, now)
            .filterKeys { it !in setOf(Methods.flowsList.name, Methods.logsRead.name, SampleInsight.CLOSED_KEY, SampleInsight.REJECTED_KEY) }
        ).toMutableMap()

    /** The paired devices and what is followed; none until told. */
    val links = SampleLinks(responses, ::push, ::stopped, ::text, { raise(it) }, ::end)
    private val profiles = SampleProfiles(responses, ::push)
    private val rules = SampleRules(responses, ::push)
    private val updates = SampleUpdate(scope) { push(it) }

    /** Puts rules as people have them in effect (`usual`, `bare`, `notes`, `temporary`, `mixed`), or [count] of them. */
    fun showRules(case: String = "mixed", count: Int? = null) = synchronized(lock) { rules.show(SampleRules.Case.valueOf(case.replaceFirstChar(Char::uppercase)), count) }

    /** One more connection took [rule]. */
    fun matched(rule: JsonElement) = synchronized(lock) { rules.matched(rule) }

    /** The time as it goes on from [now]: a test's own past must not be filled up to today. */
    private val made = System.nanoTime()
    private fun time(): Long = now + (System.nanoTime() - made) / 1_000_000

    private val _calls = mutableListOf<String>()
    private val _subscriptions = mutableListOf<Set<EventKind>>()
    private var subscribed: Set<EventKind> = emptySet()
    private var ticker: Job? = null

    /** Whether the sample kernel runs: the app's start and stop buttons switch it. */
    var running = false
        private set

    /** Method names called so far. */
    val calls: List<String> get() = synchronized(lock) { _calls.toList() }

    private val _sent = mutableListOf<Pair<String, String>>()

    /** Each call's method and parameters as JSON, for tests to check what was asked. */
    val sent: List<Pair<String, String>> get() = synchronized(lock) { _sent.toList() }

    /** Every subscription asked for, in order. */
    val subscriptions: List<Set<EventKind>> get() = synchronized(lock) { _subscriptions.toList() }

    override fun start() {
        // The connection is there; whether the kernel answers depends on [running].
        events.trySend(KernelSignal.Status(if (running) ConnectionStatus.Open else ConnectionStatus.Stopped))
        if (running) events.trySend(KernelSignal.Opened)
    }

    override fun stop() {
        setRunning(false)
    }

    /** Starts or stops the sample kernel, reporting it as a real connection would. */
    fun setRunning(on: Boolean) {
        if (on == running) return
        running = on
        if (on) {
            events.trySend(KernelSignal.Status(ConnectionStatus.Connecting))
            events.trySend(KernelSignal.Status(ConnectionStatus.Open))
            events.trySend(KernelSignal.Opened)
            startTicker()
        } else {
            ticker?.cancel()
            ticker = null
            events.trySend(KernelSignal.Status(ConnectionStatus.Retrying("内核没有运行")))
        }
    }

    override fun subscribe(kinds: Set<EventKind>) {
        synchronized(lock) {
            _subscriptions += kinds
            subscribed = kinds
        }
    }

    /**
     * A real data sample's connections (`apps/fixtures/insight-vm`, its `flows.list.*.json`
     * copied into [dir]), their times moved so the newest is 20 seconds ago, so the list's
     * 15-minute window holds what it held then, and onto the sample kernel's network (the macOS
     * sample's `useRealFlows`). The sample's `insight.outbounds` and
     * `traffic.history.minute` come along when it has them. False when a connections file is
     * missing or does not decode.
     */
    fun useRealFlows(dir: java.io.File, nowMs: Long = System.currentTimeMillis()): Boolean = synchronized(lock) {
        fun read(scope: String) = runCatching {
            dev.rivulet.control.RivuletJson.decodeFromString(FlowList.serializer(), java.io.File(dir, "flows.list.$scope.json").readText())
        }.getOrNull()
        val active = read("active") ?: return false
        val closed = read("closed") ?: return false
        val rejected = read("rejected") ?: return false
        val latest = (active.flows + closed.flows + rejected.flows).maxOfOrNull { maxOf(it.startedMs, it.endedMs ?: 0) } ?: 0
        val delta = nowMs - 20_000 - latest
        // Moved onto the network the sample kernel is on, as they are moved in time, so the
        // current network's reports and the connections agree.
        val network = (responses[Methods.daemonInfo.name] as? DaemonInfo)?.network?.id
        fun moved(list: FlowList) = list.copy(flows = list.flows.map { f ->
            f.copy(
                startedMs = if (f.startedMs > 0) f.startedMs + delta else 0, endedMs = f.endedMs?.let { it + delta },
                networkId = f.networkId?.let { network ?: it },
                detail = f.detail?.let { d ->
                    d.copy(
                        dns = d.dns?.let { dns -> dns.copy(fakeip = dns.fakeip?.let { it.copy(queriedMs = it.queriedMs + delta) }) },
                        rate = d.rate?.let { it.copy(startMs = it.startMs + delta) },
                        session = d.session?.let { it.copy(establishedMs = it.establishedMs + delta) },
                    )
                },
            )
        })
        responses[Methods.flowsList.name] = moved(active)
        responses[SampleInsight.CLOSED_KEY] = moved(closed)
        responses[SampleInsight.REJECTED_KEY] = moved(rejected)
        // What else the sample has: the outbounds' figures and the last hour's minutes, moved the same.
        fun text(name: String) = java.io.File(dir, name).takeIf { it.isFile }?.readText()
        text("insight.outbounds.json")?.let {
            runCatching { dev.rivulet.control.RivuletJson.decodeFromString(dev.rivulet.control.InsightOutbounds.serializer(), it) }.getOrNull()
        }?.let { responses[Methods.insightOutbounds.name] = it.copy(atMs = it.atMs + delta, network = network ?: it.network) }
        text("traffic.history.minute.json")?.let {
            runCatching { dev.rivulet.control.RivuletJson.decodeFromString(dev.rivulet.control.TrafficHistory.serializer(), it) }.getOrNull()
        }?.let { h ->
            // By whole minutes, so the points stay on the minute.
            val minutes = Math.floorDiv(delta, 60_000L) * 60_000
            responses["traffic.history.minute"] = h.copy(points = h.points.map { p -> p.copy(timeMs = p.timeMs + minutes) })
        }
        true
    }

    /** The day the insight's answers are taken from. */
    private var day = SampleDay(SampleDay.Case.Calm, now)

    /** Answers from a day of [case] from now on: its connections, and in the insight what they
     * come to. */
    fun useDay(case: SampleDay.Case, nowMs: Long = System.currentTimeMillis()) = synchronized(lock) {
        useInsight(SampleInsight.Case.Calm, nowMs)
        day = SampleDay(case, nowMs)
        responses += day.connections()
        responses[Methods.networkList.name] = SampleNetworks.known(SampleInsight.network) + SampleDay.office
        val state = responses[Methods.stateGet.name] as RuntimeState
        val proxy = state.groups.getValue("proxy").copy(members = day.nodes, tcp = day.selected, udp = day.selected)
        responses[Methods.stateGet.name] = state.copy(groups = state.groups + ("proxy" to proxy), selectors = state.selectors + ("proxy" to day.selected))
        moving = true
    }

    /** The day's connections move bytes, beside the traffic in all. */
    private var moving = false

    /** Answers with the home page's sample, ordinary or failing: its nodes and sites, and connections
     * and log lines that go with them. */
    fun useInsight(case: SampleInsight.Case, nowMs: Long = System.currentTimeMillis()) = synchronized(lock) {
        moving = false
        responses += SampleInsight.responses(case, nowMs)
        (responses[Methods.daemonInfo.name] as? dev.rivulet.control.DaemonInfo)?.let { responses[Methods.daemonInfo.name] = it.copy(network = SampleInsight.network) }
        responses[Methods.networkList.name] = SampleNetworks.known(SampleInsight.network)
    }

    /**
     * `route.explain` for a connection the sample has, from that connection's own route: the
     * rule its reason names (`rule 2 (example sites)`, one-based) or `final`, and the chain of
     * its selector choices. Null for a destination none of them went to.
     */
    private fun explain(params: dev.rivulet.control.Explain): JsonElement? {
        val list = responses[Methods.flowsList.name] as? FlowList ?: return null
        val scopes = listOf(dev.rivulet.control.FlowScope.Active, dev.rivulet.control.FlowScope.Closed, dev.rivulet.control.FlowScope.Rejected)
        val flows = scopes.flatMap { page(list, FlowPage(limit = 1000, scope = it)).flows }
        val flow = when (val v = params.variant) {
            is dev.rivulet.control.Explain.Variant.FlowId -> flows.firstOrNull { it.id == v.value }
            is dev.rivulet.control.Explain.Variant.Destination -> flows.firstOrNull { v.value == it.destination || v.value == named(it) }
        } ?: return null
        return explanation(flow)
    }

    /** The subscriptions of the configuration in use, and those of the others with their names:
     * the only one refused, or three with their own states. */
    fun showSources(several: Boolean) = synchronized(lock) {
        val list = sources(System.currentTimeMillis()).let { if (several) it else it.take(1) }
        responses[Methods.subscriptionList.name] = list
        val view = responses[Methods.configGet.name] as ConfigView
        val given = JsonArray(list.map { s -> JsonObject(SAMPLE_SOURCE as JsonObject + ("name" to JsonPrimitive(s.name))) })
        fun with(c: JsonElement) = JsonObject(c as JsonObject + ("subscriptions" to given))
        responses[Methods.configGet.name] = view.copy(config = with(view.config), file = view.file.copy(config = with(view.file.config), text = JsonText.pretty(with(view.file.config))))
    }

    /** The endpoints in trouble: `wg` without its key here, `ts` waiting for a login. */
    fun breakEndpoints() = synchronized(lock) { SampleEndpoints.breakAll(responses, System.currentTimeMillis()) }

    /** A conclusion starts to hold, as the kernel announces it. */
    fun raise(c: dev.rivulet.control.Conclusion) {
        synchronized(lock) {
            @Suppress("UNCHECKED_CAST")
            val list = responses[Methods.conclusionsList.name] as List<dev.rivulet.control.Conclusion>
            responses[Methods.conclusionsList.name] = list.filter { it.key != c.key } + c
        }
        push(Notice.Payload.ConclusionStarted(c))
    }

    /** The conclusion [key] no longer holds. */
    private fun end(key: String) {
        val c = synchronized(lock) {
            @Suppress("UNCHECKED_CAST")
            val list = responses[Methods.conclusionsList.name] as List<dev.rivulet.control.Conclusion>
            responses[Methods.conclusionsList.name] = list.filter { it.key != key }
            list.firstOrNull { it.key == key }
        } ?: return
        push(
            Notice.Payload.ConclusionEnded(
                dev.rivulet.control.ConclusionEnded(
                    args = c.args, ended = dev.rivulet.control.ConclusionEnd.Recovered, endedMs = System.currentTimeMillis(), evidence = c.evidence, key = c.key, kind = c.kind,
                    level = c.level, `object` = c.`object`, scope = c.scope, sinceMs = c.sinceMs, text = c.text,
                ),
            ),
        )
    }

    /** One of the conclusions of [kind] begins again now. */
    fun raise(kind: String, nowMs: Long = System.currentTimeMillis()) {
        @Suppress("UNCHECKED_CAST")
        val held = synchronized(lock) { responses[Methods.conclusionsList.name] as? List<dev.rivulet.control.Conclusion> }.orEmpty()
        held.firstOrNull { it.kind.raw == kind }?.let { raise(it.copy(sinceMs = nowMs, quiet = null)) }
    }

    /** The shared sample of conclusions (`apps/fixtures/conclusions`, copied into the app's
     * files as [dir]): its conclusions, and the timeline of their starts and ends, moved to now,
     * and its network the current one. */
    fun useConclusions(dir: java.io.File, nowMs: Long = System.currentTimeMillis()): Boolean = synchronized(lock) {
        val info = responses[Methods.daemonInfo.name] as? DaemonInfo
        if (info != null && info.network == null) responses[Methods.daemonInfo.name] = info.copy(network = SampleInsight.network)
        val current = (responses[Methods.daemonInfo.name] as? DaemonInfo)?.network?.id ?: SampleInsight.network.id
        val sample = runCatching { ConclusionSample.load(dir, nowMs, current) }.getOrNull() ?: return false
        responses[Methods.conclusionsList.name] = sample.conclusions.filter { it.level != dev.rivulet.control.ConclusionLevel.RecordOnly }
        val timeline = responses[Methods.insightTimeline.name] as? dev.rivulet.control.InsightTimeline
        // The sample's own events stay; the conclusions' starts and ends join them.
        val events = timeline?.entries.orEmpty().filter {
            it.event.payload !is dev.rivulet.control.Event.Payload.ConclusionStarted && it.event.payload !is dev.rivulet.control.Event.Payload.ConclusionEnded
        }
        responses[Methods.insightTimeline.name] = dev.rivulet.control.InsightTimeline(
            entries = (events + sample.timeline).sortedBy { it.atMs }, sinceMs = timeline?.sinceMs ?: (nowMs - 3_600_000), untilMs = nowMs,
        )
        true
    }

    /** Replaces the canned answer of a method. */
    fun respond(method: String, value: Any) = synchronized(lock) {
        responses[method] = value
        told += method
    }

    /** What is answered as it was told, whatever the rules shown would say. */
    private val told = mutableSetOf<String>()

    /** A newer version of the app, in the state [case] names; a check finds it, and it downloads. */
    fun offerUpdate(case: String) = updates.offer(case)

    /** The configuration in use, or [profile], is a provider's, which gave [config] or what it has;
     * its file is at [path]. */
    fun provide(profile: String? = null, config: JsonElement? = null, path: String? = null, pending: Boolean = false) =
        synchronized(lock) { profiles.provide(profile, config, path, managed(System.currentTimeMillis(), pending)) }

    /** The configuration [profile], not in use, is [view]. */
    fun keep(profile: String, view: ConfigView) = synchronized(lock) { profiles.keep(profile, view) }

    /** The file of the configuration [profile] holds [text], which cannot be used while it has
     * [what] in it. */
    fun spoil(profile: String, text: String, what: String) = synchronized(lock) { profiles.spoil(profile, text, what) }

    /** The file of the configuration [profile]. */
    internal fun text(profile: String): String = synchronized(lock) { profiles.text(profile) }

    private val failures = mutableMapOf<String, RpcException>()

    /** The next call of a method fails with [error]. */
    fun fail(method: String, error: RpcException) = synchronized(lock) { failures[method] = error }

    private val refused = mutableMapOf<String, RpcException>()

    /** Every call of a method fails with [error], until there is none. */
    fun refuse(method: String, error: RpcException?) {
        synchronized(lock) { if (error == null) refused.remove(method) else refused[method] = error }
    }

    private fun failing(method: String) {
        (failures.remove(method) ?: refused[method])?.let { throw it }
    }

    /** How long everything takes to be answered. */
    @Volatile
    var answersAfterMs = 0L

    /** How long putting another configuration to use takes. */
    var switchTakesMs = 0L

    /** Sends an event as the daemon would. */
    fun push(payload: Notice.Payload, generation: Long = 52) {
        events.trySend(KernelSignal.Event(Update.Event(Notice(payload = payload, generation = generation))))
    }

    private var busy: SampleBusy? = null
    private var hurry: Job? = null

    /** From now on something is always new: [lines] of the log and [flows] connections a second. */
    fun beBusy(lines: Int = 3, flows: Int = 2) {
        useDay(SampleDay.Case.Calm)
        val busy = synchronized(lock) { SampleBusy((responses[Methods.flowsList.name] as FlowList).flows, System.currentTimeMillis()).also { busy = it } }
        hurry?.cancel()
        hurry = scope?.launch {
            launch { while (lines > 0) { delay(1000L / lines); logLine() } }
            while (flows > 0) {
                delay(1000L / flows)
                val at = System.currentTimeMillis()
                val (new, ended) = synchronized(lock) {
                    val new = busy.begin(at)
                    val ended = busy.end(at)
                    val open = (responses[Methods.flowsList.name] as FlowList).flows.filter { it.id != ended?.second?.id } + new
                    responses[Methods.flowsList.name] = FlowList(flows = open, total = open.size.toLong())
                    if (ended != null) (listOf(ended.first) + (responses[SampleInsight.CLOSED_KEY] as FlowList).flows).let { responses[SampleInsight.CLOSED_KEY] = FlowList(flows = it, total = it.size.toLong()) }
                    new to ended
                }
                val kinds = synchronized(lock) { subscribed }
                if (EventKind.FlowOpened in kinds) push(Notice.Payload.FlowOpened(new))
                if (ended != null && EventKind.FlowClosed in kinds) push(Notice.Payload.FlowClosed(ended.second))
            }
        }
    }

    /** The busy sample's log goes on by a line. */
    fun logLine() {
        val line = synchronized(lock) { busy?.line(System.currentTimeMillis()) } ?: return
        if (EventKind.Log in synchronized(lock) { subscribed }) push(Notice.Payload.Log(line))
    }

    private fun startTicker() {
        val scope = scope ?: return
        ticker?.cancel()
        ticker = scope.launch {
            var i = 0
            while (isActive) {
                delay(1000 - System.currentTimeMillis() % 1000)
                if (!running) break
                if (EventKind.TrafficTotal !in synchronized(lock) { subscribed }) continue
                val t = System.currentTimeMillis() / 1000 * 1000 - 1000
                i += 1
                val moves = synchronized(lock) { if (moving) day.moves(i.toLong()) else null }
                if (moves != null) {
                    val down = moves.sumOf { it.downloadRate }
                    val up = moves.sumOf { it.uploadRate }
                    val point = TrafficPoint(downloadedBytes = down, intervalMs = 1000, split = split(down + up), timeMs = t, uploadedBytes = up)
                    if (EventKind.Traffic in synchronized(lock) { subscribed }) push(Notice.Payload.Traffic(TrafficSample(flows = moves, point = point)))
                    push(Notice.Payload.TrafficTotal(point))
                    continue
                }
                val down = Traffic.wave(i, 1.4e6, 3.0e6, 6.0)
                val up = Traffic.wave(i, 6e4, 1.6e5, 5.0)
                push(Notice.Payload.TrafficTotal(TrafficPoint(downloadedBytes = down, intervalMs = 1000, split = split(down + up), timeMs = t, uploadedBytes = up)))
            }
        }
    }

    /** Most of it through the nodes, a little direct. */
    private fun split(bytes: Long) = (bytes * 6 / 100).let { TrafficSplit(direct = it, mesh = 0, proxy = bytes - it) }

    /** A page as the kernel cuts it, small enough that every reader has to put several together.
     * Of earlier versions it has the contents it was given ([remember]). */
    private fun page(now: ConfigView, query: ConfigQuery): ConfigPage {
        val view = query.generation?.takeIf { it != now.generation }?.let { past[it] ?: throw RpcException(ErrorCode.NOT_FOUND, "no generation $it") } ?: now
        val text = RivuletJson.encodeToString(view)
        val start = query.offset.toInt()
        val end = minOf(start + 4096, text.length)
        return ConfigPage(generation = view.generation, next = end.toLong().takeIf { end < text.length }, revision = "${text.hashCode()}", text = text.substring(start, end))
    }

    private val past = mutableMapOf<Long, ConfigView>()

    /** The configuration that was in use as [generation] had these route [rules]. */
    fun remember(generation: Long, rules: List<JsonElement>) = synchronized(lock) {
        val now = responses[Methods.configGet.name] as ConfigView
        past[generation] = now.copy(generation = generation, config = JsonObject((now.config as JsonObject) + ("rules" to JsonArray(rules))))
    }

    /** Endpoints written and set here show on their pages, as the daemon would apply them. */
    private fun keep(params: Any?) {
        if (params is dev.rivulet.control.WritePatch) params.patch?.let { SampleEndpoints.write(responses, it) }
        if (params is dev.rivulet.control.DeviceUpdate) SampleEndpoints.setDevice(responses, params.changes)
    }

    private fun choose(selection: Selection) {
        val state = responses[Methods.stateGet.name] as RuntimeState
        val group = state.groups[selection.group]?.let { mapOf(selection.group to it.copy(tcp = selection.member, udp = it.udp?.let { selection.member })) }.orEmpty()
        responses[Methods.stateGet.name] = state.copy(selectors = state.selectors + (selection.group to selection.member), groups = state.groups + group)
    }

    /** A request about the configuration or the device while it does not run. */
    internal fun stopped(method: String, params: Any?): Any? = synchronized(lock) {
        _calls += method
        failing(method)
        if (updates.answers(method)) return updates.call(method, params)
        profiles.answer(method, params)?.let { return if (params is ConfigQuery) page(it.value as ConfigView, params) else it.value }
        if (params is Selection) {
            _sent += method to dev.rivulet.control.RivuletJson.encodeToString(Selection.serializer(), params)
            choose(params)
            return dev.rivulet.control.Empty()
        }
        val value = responses[method]
        // What the next start goes on with; nothing is measured or running.
        if (value is RuntimeState) return value.copy(components = emptyList(), groups = emptyMap(), latency = emptyMap())
        if (params is ConfigQuery) return page(value as ConfigView, params)
        keep(params)
        value
    }

    @Suppress("UNCHECKED_CAST")
    override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P): R {
        if (!running) throw RpcException(ErrorCode.DISCONNECTED, "内核没有运行")
        if (answersAfterMs > 0) delay(answersAfterMs)
        if (method.name == Methods.profileSwitch.name) delay(switchTakesMs)
        val value: Any? = synchronized(lock) {
            _calls += method.name
            failing(method.name)
            if (method.name != Methods.insightReport.name) {
                runCatching { dev.rivulet.control.RivuletJson.encodeToString(method.params, params) }.getOrNull()?.let { _sent += method.name to it }
            }
            if (method.name !in told) rules.answer(method.name, params)?.let { return it.value as R }
            profiles.answer(method.name, params)?.let { return (if (params is ConfigQuery) page(it.value as ConfigView, params) else it.value) as R }
            when {
                updates.answers(method.name) -> return updates.call(method.name, params) as R
                links.answers(method.name) -> return links.call(method.name, params) as R
                params is ConfigQuery -> (responses[method.name] as? ConfigView)?.let { page(it, params) }
                method.name == Methods.trafficHistory.name && params is TrafficQuery ->
                    responses["traffic.history.${params.resolution.raw}"]
                method.name == Methods.trafficMinute.name && params is TrafficMinuteQuery ->
                    responses[method.name] ?: minute(params.timeMs)
                method.name == Methods.logsRead.name && params is dev.rivulet.control.LogQuery && busy != null -> busy?.read(params)
                method.name == Methods.flowsList.name && params is FlowPage ->
                    (if (moving) day.answer(params) else null) ?: (responses[method.name] as? FlowList)?.let { rules.placed(page(it, params), params.scope) }
                method.name == Methods.domainRegistrable.name && params is dev.rivulet.control.RegistrableRequest ->
                    params.names.map { dev.rivulet.control.Registrable(name = it, registrableDomain = registrable(it)) }
                method.name == Methods.routeExplain.name && params is dev.rivulet.control.Explain ->
                    explain(params) ?: responses[method.name]
                // A whole file, as edited in another app: what applying it changes.
                method.name == Methods.configPlan.name && params is dev.rivulet.control.PlanRequest && params.variant is dev.rivulet.control.PlanRequest.Variant.Config ->
                    (responses[method.name] as Preview).copy(
                        affectedFlows = 31,
                        diff = Plan(
                            affected = emptyList(),
                            components = listOf(dev.rivulet.control.Changed(change = Change.Modified, kind = ComponentKind.Outbound, name = "proxy")),
                            dnsRulesChanged = false, dnsSettingsChanged = false, routeRulesChanged = true, routeSettingsChanged = false,
                        ),
                    )
                // Asked for again, one of [showSources] is as it was; it was only asked.
                method.name == Methods.subscriptionUpdate.name && params is SubscriptionUpdate ->
                    (responses[Methods.subscriptionList.name] as List<SubscriptionStatus>).firstOrNull { it.name == params.name && (it.failed || it.usingCache || it.name != "airport") }?.copy(checkedMs = System.currentTimeMillis()) ?: responses[method.name]
                method.name == Methods.configImport.name && params is dev.rivulet.control.ConfigImportInput -> responses[method.name] ?: SampleImport.preview(params)
                method.name == Methods.subscriptionParse.name && params is dev.rivulet.control.SubscriptionParse -> SampleImport.nodes(params.text)
                method.name == Methods.profileRead.name && params is dev.rivulet.control.ProfileName -> profiles.text(params.name)
                method.name == Methods.insightServices.name && params is dev.rivulet.control.InsightServicesQuery && params.network != null ->
                    (responses[method.name] as? dev.rivulet.control.InsightServices)?.copy(network = params.network!!)
                params is InsightSiteQuery -> responses[method.name] ?: rerouted(day.answer(params) as InsightSiteDetail)
                else -> responses[method.name] ?: day.answer(params)
            }
        }
        if (method.name == Methods.configTakeover.name) synchronized(lock) { profiles.takeOver() }
        if (method.name == Methods.configHandBack.name) synchronized(lock) { profiles.handBack() }
        synchronized(lock) { keep(params) }
        val replaced = (params as? dev.rivulet.control.WritePatch)?.replacesOverlays ?: (params as? dev.rivulet.control.Takeover)?.replacesOverlays
        if (replaced != null) {
            synchronized(lock) { overlays = overlays.filter { it.id !in replaced } }
            push(Notice.Payload.ConfigApplied(dev.rivulet.control.ConfigChange(generation = 53, source = dev.rivulet.control.HistorySource.Write)))
        }
        if (method.name == Methods.overlayAdd.name && params is dev.rivulet.control.NewOverlay) {
            val overlay = synchronized(lock) { revisit(params.patch); add(params) }
            push(Notice.Payload.OverlayAdded(overlay))
            return OverlayAdded(generation = 53, id = overlay.id) as R
        }
        if (method.name == Methods.overlayRemove.name && params is dev.rivulet.control.RemoveOverlay) synchronized(lock) {
            overlays.firstOrNull { it.id == params.id }?.also { gone -> overlays = overlays - gone }
        }?.let { push(Notice.Payload.OverlayRemoved(it)) }
        if (value != null) return value as R
        when {
            // Naming a network answers with it and tells every client, as the daemon does.
            method.name == Methods.networkSetName.name && params is dev.rivulet.control.NetworkNaming ->
                return synchronized(lock) { SampleNetworks.setName(responses, params) }.also { push(Notice.Payload.NetworkNamed(it)) } as R
            method.name == Methods.networkReportWifiName.name && params is dev.rivulet.control.WifiNameReport ->
                return synchronized(lock) { SampleNetworks.reportWifiName(responses, params) }.also { push(Notice.Payload.NetworkNamed(it)) } as R
            method.name == Methods.subscriptionPreview.name && params is SubscriptionPreview -> {
                if (params.name != "airport") throw RpcException(ErrorCode.NOT_FOUND, "no subscription '${params.name}'")
                return SubscriptionPreviewResult(process = process(params.process)) as R
            }
            method.name == Methods.selectorSelect.name && params is Selection -> {
                synchronized(lock) { choose(params) }
                push(Notice.Payload.SelectorChanged(params))
            }
            method.name == Methods.modeSet.name && params is Mode -> synchronized(lock) {
                val state = responses[Methods.stateGet.name] as RuntimeState
                responses[Methods.stateGet.name] = state.copy(mode = params.mode)
            }
            method.name == Methods.tailscaleSetExitNode.name && params is TailscaleSetExitNode -> return setExitNode(params) as R
            method.name == Methods.tailscaleLogin.name && params is dev.rivulet.control.TailscaleLogin -> return login(params.name) as R
            method.name == Methods.logsSetLevel.name && params is dev.rivulet.control.SetLogLevel -> synchronized(lock) {
                val logs = responses[Methods.logsRead.name] as LogList
                val level = params.level ?: LogLevel.Info
                responses[Methods.logsRead.name] = logs.copy(level = level)
                return dev.rivulet.control.LogLevelChange(default = LogLevel.Info, level = level, previous = logs.level) as R
            }
            method.name == Methods.diagnoseRun.name && params is dev.rivulet.control.DiagnoseRequest -> {
                delay(800)
                return diagnosis(params, System.currentTimeMillis()) as R
            }
            method.name == Methods.outboundsTest.name && params is dev.rivulet.control.LatencyTest -> {
                // Each outbound answers after a moment, as `latency_tested` events.
                val results = params.outbounds.map { tag ->
                    val cold = 120L + (tag.hashCode() and 0xff)
                    sampleLatency(tag, cold, cold / 3, System.currentTimeMillis())
                }
                delay(600)
                synchronized(lock) {
                    val state = responses[Methods.stateGet.name] as RuntimeState
                    responses[Methods.stateGet.name] = state.copy(latency = state.latency + results.associateBy { it.outbound })
                }
                results.forEach { push(Notice.Payload.LatencyTested(it)) }
                return results as R
            }
            method.name == Methods.tailscalePing.name && params is TailscalePing -> {
                delay(400)
                val p = tailscale().peers.first { it.name == params.peer }
                return TailscalePingResult(
                    directAddress = p.directAddress, ip = p.addresses.first(), latencyMs = (p.latencyMs ?: 30.0) + 1.3, peer = p.name,
                    relay = p.relay.takeIf { p.path == TailscalePath.Relay },
                ) as R
            }
        }
        if (method.result.descriptor.serialName.endsWith("Empty")) return dev.rivulet.control.Empty() as R
        throw RpcException(ErrorCode.UNSUPPORTED, "sample kernel has no ${method.name}")
    }

    private fun tailscale(): TailscaleStatus = synchronized(lock) { (responses[Methods.tailscaleStatus.name] as List<*>).first() as TailscaleStatus }

    private fun putTailscale(s: TailscaleStatus) = synchronized(lock) { responses[Methods.tailscaleStatus.name] = listOf(s) }

    /** The login page of the endpoint [name], once it waits for one. */
    private fun login(name: String?): TailscaleStatus = synchronized(lock) {
        val all = (responses[Methods.tailscaleStatus.name] as List<*>).filterIsInstance<TailscaleStatus>()
        val asked = (all.firstOrNull { it.name == name } ?: all.first()).let { if (it.state == TailscaleState.NeedsLogin) it.copy(loginUrl = "https://login.tailscale.com/a/1a2b3c4d") else it }
        responses[Methods.tailscaleStatus.name] = all.map { if (it.name == asked.name) asked else it }
        asked
    }

    /** As the daemon does: a runtime choice over this device's `exit_node` setting ("nas"). */
    /** The macOS App's sample diagnosis, for the target asked. */
    private fun diagnosis(request: dev.rivulet.control.DiagnoseRequest, now: Long): dev.rivulet.control.Diagnosis {
        val v6 = "2606:2800:21f:cb07:6820:80da:af6b:8b2c"
        val udp = request.network == dev.rivulet.control.DiagnoseNetwork.Udp
        return dev.rivulet.control.Diagnosis(
            capture = dev.rivulet.control.DiagnoseStep(
                assumptions = emptyList(), elapsedMs = 1, elapsedUs = 1_840,
                result = CaptureStatus(actual = CaptureActual(systemProxy = false, tun = true), desired = CaptureSettings(tun = true), platformControlled = true),
            ),
            dns = dev.rivulet.control.DiagnoseStep2(
                assumptions = emptyList(), elapsedMs = 18, elapsedUs = 18_412,
                result = dev.rivulet.control.DiagnoseDns(
                    addresses = listOf("93.184.215.14", v6), origin = dev.rivulet.control.DnsOrigin.Route,
                    queries = listOf(
                        dev.rivulet.control.DiagnoseDnsQuery(
                            addresses = listOf("93.184.215.14"), cache = dev.rivulet.control.DiagnoseDnsCache.Miss, queryType = "A",
                            rcode = "NOERROR", server = "cloudflare", servers = listOf("cloudflare"),
                        ),
                        dev.rivulet.control.DiagnoseDnsQuery(
                            addresses = listOf(v6), cache = dev.rivulet.control.DiagnoseDnsCache.Hit, queryType = "AAAA",
                            rcode = "NOERROR", server = "cloudflare", servers = listOf("cloudflare"),
                        ),
                    ),
                ),
            ),
            events = dev.rivulet.control.DiagnoseStep5(
                assumptions = emptyList(), elapsedMs = 0, elapsedUs = 96,
                result = listOf(
                    dev.rivulet.control.DiagnoseEvent(atMs = now - 540_000, generation = 52, kind = dev.rivulet.control.DiagnoseEventKind.NetworkChanged, message = "default network interface changed", names = emptyList()),
                    dev.rivulet.control.DiagnoseEvent(
                        atMs = now - 420_000, code = ReasonCode.OutboundTimeout, generation = 52, kind = dev.rivulet.control.DiagnoseEventKind.ComponentError,
                        message = "dial", params = emptyMap(), names = listOf("us-naive"),
                    ),
                    dev.rivulet.control.DiagnoseEvent(
                        atMs = now - 360_000, code = ReasonCode.GroupFailure, generation = 52, kind = dev.rivulet.control.DiagnoseEventKind.GroupSwitched,
                        message = "Tcp selection changed: Failure", params = emptyMap(), names = listOf("auto", "us-naive", "sg-naive"),
                    ),
                    dev.rivulet.control.DiagnoseEvent(
                        atMs = now - 300_000, generation = 52, kind = dev.rivulet.control.DiagnoseEventKind.SelectorChanged,
                        message = "proxy selected tokyo-naive", names = listOf("proxy", "tokyo-naive"),
                    ),
                    dev.rivulet.control.DiagnoseEvent(atMs = now - 120_000, generation = 52, kind = dev.rivulet.control.DiagnoseEventKind.LatencyTested, message = "86 ms", names = listOf("tokyo-naive")),
                    dev.rivulet.control.DiagnoseEvent(
                        atMs = now - 45_000, code = ReasonCode.DnsTimeout, generation = 52, kind = dev.rivulet.control.DiagnoseEventKind.DnsFailed,
                        message = "tracker.example.net: lookup timed out after 5s", domain = "tracker.example.net",
                        params = mapOf("timeout_ms" to kotlinx.serialization.json.JsonPrimitive(5_000)), names = emptyList(),
                    ),
                ),
            ),
            generation = 52, network = request.network,
            probe = dev.rivulet.control.DiagnoseStep4(
                assumptions = listOf("sniffing and process rules are not simulated"), elapsedMs = 412, elapsedUs = 412_306,
                result = dev.rivulet.control.DiagnoseProbe(
                    segments = LatencySegments(connectMs = 238, connectUs = 238_517, handshakeMs = 81, handshakeUs = 81_204, resolveMs = 3, resolveUs = 3_412),
                    tcpConnected = !udp, tlsHandshake = !udp, udpSupported = if (udp) true else null,
                    way = if (udp) null else SampleDay.probed("tokyo-naive", dns = 22.0, node = 76.0, site = 163.0, processing = 81.0),
                ),
            ),
            route = dev.rivulet.control.DiagnoseStep3(
                assumptions = listOf("inbound unknown"), elapsedMs = 0, elapsedUs = 214,
                result = dev.rivulet.control.DiagnoseRoute(
                    chain = listOf("proxy", "tokyo-naive"), outbound = "tokyo-naive", rule = 1, ruleName = "example sites",
                    trace = kotlinx.serialization.json.JsonNull,
                ),
            ),
            target = request.target,
        )
    }

    private fun setExitNode(r: TailscaleSetExitNode): TailscaleStatus {
        val s = tailscale()
        val name = when {
            r.off == true -> null
            r.node != null -> r.node
            else -> s.configuredExitNode?.let { "$it.example.ts.net" }
        }
        val chosen = r.off == true || r.node != null
        val next = s.copy(
            exitNodeOff = if (r.off == true) true else null,
            exitNode = name?.let { TailscaleExitNode(allowLanAccess = true, chosen = chosen, peer = it, selector = it.substringBefore('.'), usable = true) },
            peers = s.peers.map { it.copy(exitNodeInUse = if (it.exitNode) it.name == name else null) },
        )
        putTailscale(next)
        return next
    }

    /** A file arrives from another device, as the daemon tells it. */
    fun receive(name: String, from: String, content: ByteArray, endpoint: String = "ts") {
        synchronized(lock) {
            inbox[name] = content
            responses[Methods.tailscaleFileList.name] = inbox.map { (n, c) -> TaildropFile(filename = n, receivedMs = System.currentTimeMillis(), size = c.size.toLong(), name = endpoint) }
        }
        push(Notice.Payload.TaildropReceived(TaildropReceived(filename = name, from = from, size = content.size.toLong(), name = endpoint)))
    }

    private val inbox = linkedMapOf<String, ByteArray>()

    /** Sending reads the file's size and reports progress for a few seconds; taking writes the
     * waiting file into the descriptor. */
    @Suppress("UNCHECKED_CAST")
    override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P, fd: java.io.FileDescriptor, timeoutMs: Long): R {
        if (!running) throw RpcException(ErrorCode.DISCONNECTED, "内核没有运行")
        synchronized(lock) {
            _calls += method.name
            runCatching { dev.rivulet.control.RivuletJson.encodeToString(method.params, params) }.getOrNull()?.let { _sent += method.name to it }
        }
        return when {
            method.name == Methods.tailscaleFileSend.name && params is TaildropSend -> {
                val size = java.io.FileInputStream(fd).channel.size()
                val id = params.id ?: "s${System.nanoTime()}"
                val target = tailscale().peers.first { it.id == params.target || it.name == params.target }.name
                scope?.launch {
                    for (step in 1..STEPS) {
                        delay(700)
                        val state = if (step == STEPS) TaildropSendState.Done else TaildropSendState.Sending
                        push(Notice.Payload.TaildropSending(TaildropSending(id = id, filename = params.filename, sent = size * step / STEPS, size = size, state = state, name = "ts", target = target)))
                    }
                }
                TaildropSendStarted(id = id) as R
            }
            method.name == Methods.tailscaleFileTake.name && params is TaildropTake -> {
                val content = synchronized(lock) {
                    val c = inbox.remove(params.filename)
                    responses[Methods.tailscaleFileList.name] = inbox.map { (n, b) -> TaildropFile(filename = n, receivedMs = 0, size = b.size.toLong(), name = "ts") }
                    c
                } ?: throw RpcException(ErrorCode.NOT_FOUND, "no waiting file ${params.filename}")
                java.io.FileOutputStream(fd).write(content)
                TaildropTaken(size = content.size.toLong()) as R
            }
            else -> throw RpcException(ErrorCode.UNSUPPORTED, "sample kernel has no ${method.name}")
        }
    }

    /** Sorts and pages the canned flows as the kernel would; ended and refused ones are the
     * same connections, ended or refused. */
    private fun minute(time: Long): TrafficMinute {
        val empty = TrafficBytes(downloadedBytes = 0, uploadedBytes = 0)
        val history = (responses["traffic.history.minute"] as TrafficHistory).points
        val nowMs = System.currentTimeMillis()
        val point = if ((nowMs - 1) / 60_000 * 60_000 == time) {
            history.last().copy(timeMs = time, intervalMs = nowMs - time)
        } else history.firstOrNull { it.timeMs == time } ?: return TrafficMinute(flows = emptyList(), other = empty)
        val flows = (responses[Methods.flowsList.name] as FlowList).flows.filter { it.startedMs < time + point.intervalMs }.take(3)
        fun parts(down: Long, up: Long) = flows.mapIndexed { index, flow ->
            TrafficContribution(app = flow.app, service = flow.service ?: flow.registrableDomain, id = flow.id,
                generation = flow.generation, startedMs = flow.startedMs, networkId = flow.networkId, outbound = flow.route.outbound,
                downloadedBytes = down * listOf(6, 3, 1)[index] / 10, uploadedBytes = up * listOf(1, 6, 3)[index] / 10)
        }
        fun slice(down: Long, up: Long): TrafficSlice {
            val span = minOf(point.intervalMs, 1000L)
            return TrafficSlice(parts(down, up), span, time + point.intervalMs - span, TrafficBytes(down, up))
        }
        val down = point.downloadedBytes / maxOf(1, point.intervalMs / 1000)
        val up = point.uploadedBytes / maxOf(1, point.intervalMs / 1000)
        val items = parts(point.downloadedBytes, point.uploadedBytes)
        val outbounds = items.groupBy { it.outbound.orEmpty() }.mapValues { (_, rows) ->
            TrafficBytes(rows.sumOf { it.downloadedBytes }, rows.sumOf { it.uploadedBytes })
        }
        return TrafficMinute(point = point.copy(outbounds = outbounds), flows = items, latest = slice(down, up),
            downloadPeak = slice(point.peakDownloadRate ?: down, up), uploadPeak = slice(down, point.peakUploadRate ?: up),
            other = TrafficBytes(point.downloadedBytes - items.sumOf { it.downloadedBytes }, point.uploadedBytes - items.sumOf { it.uploadedBytes }))
    }

    /** A rule added for a host that has a connection: its app connects again, the new way. */
    /** The temporary changes, as far as they put rules and groups in. */
    @Suppress("UNCHECKED_CAST")
    /** A site goes where a temporary rule for it says. */
    private fun rerouted(site: InsightSiteDetail): InsightSiteDetail {
        val to = overlays.lastOrNull { Reroute.target(it) == site.usage.site.key }?.let(Reroute::outbound) ?: return site
        val way = site.outbounds.firstOrNull { it.outbound == to } ?: InsightSiteOutbound(
            condition = InsightCondition.Fine, downloadedBytes = 0, failed = 0, flows = 0, outbound = to, response = InsightMeasure(enough = false, samples = 0), uploadedBytes = 0,
        )
        return site.copy(outbounds = listOf(way.copy(current = true)) + site.outbounds.filter { it.outbound != to }.map { it.copy(current = null) })
    }

    private var overlays: List<Overlay>
        get() = responses[Methods.overlayList.name] as? List<Overlay> ?: emptyList()
        set(now) {
            responses[Methods.overlayList.name] = now
            (responses[Methods.daemonInfo.name] as? DaemonInfo)?.let {
                responses[Methods.daemonInfo.name] = it.copy(overlays = OverlaySummary(count = now.size.toLong(), nextExpiryMs = now.mapNotNull { o -> o.expiresAtMs }.minOrNull()))
            }
            val view = responses[Methods.configGet.name] as? ConfigView ?: return
            val config = (view.file.config as? JsonObject ?: return).toMutableMap()
            for (op in now.flatMap { it.ops.array.orEmpty() }) {
                val section = op["section"].string ?: continue
                val value = op["value"] ?: continue
                val list = config[section].array.orEmpty().toMutableList()
                when (op["op"].string) {
                    "upsert" -> list.add(value)
                    "insert_rule" -> list.add(op["before"]?.let { b -> b.string?.let { name -> list.indexOfFirst { it["name"].string == name }.takeIf { it >= 0 } } ?: b.long?.toInt() } ?: list.size, value)
                }
                config[section] = JsonArray(list)
            }
            responses[Methods.configGet.name] = view.copy(config = JsonObject(config), overlays = now)
        }

    private fun add(new: dev.rivulet.control.NewOverlay): Overlay {
        val at = System.currentTimeMillis()
        val overlay = Overlay(
            actor = new.actor, createdAtMs = at, expiresAtMs = new.expiresInMs?.let { at + it }, id = (overlays.maxOfOrNull { it.id } ?: 0) + 1, note = new.note,
            ops = RivuletJson.parseToJsonElement(new.patch ?: "[]"),
        )
        overlays = overlays + overlay
        return overlay
    }

    private fun revisit(patch: String?) {
        val rule = RivuletJson.parseToJsonElement(patch ?: return).array.orEmpty().firstOrNull { it["op"].string == "insert_rule" }?.get("value") ?: return
        val list = responses[Methods.flowsList.name] as? FlowList ?: return
        val old = list.flows.firstOrNull { f -> f.domain != null && (rule["domain"].array?.any { it.string == f.domain } == true || rule["domain_suffix"].array?.any { it.string == f.registrableDomain } == true) } ?: return
        val again = old.copy(
            id = list.flows.maxOf { it.id } + 1, startedMs = System.currentTimeMillis() + 1000, downloadedBytes = 18_400, uploadedBytes = 1_900,
            route = old.route.copy(outbound = rule["to"].string?.let { to -> only(to, patch) ?: (responses[Methods.stateGet.name] as RuntimeState).selectors[to] ?: to } ?: return, reason = "rule 1" + rule["name"].string?.let { " ($it)" }.orEmpty(), selectors = emptyList()),
        )
        responses[Methods.flowsList.name] = FlowList(listOf(again) + list.flows, list.total + 1)
    }

    /** The node of the source that a group [patch] puts in has alone. */
    private fun only(group: String, patch: String): String? = SOURCE_NODES.firstOrNull { SingleNode(it, "airport").group(group) in RivuletJson.parseToJsonElement(patch).array.orEmpty() }

    /** A canned connection with an origin and a target: its own, else from its app, process,
     * name and address. */
    private fun placed(f: Flow): Flow = if (f.origin != null && f.target != null) f else f.copy(origin = f.origin ?: origin(f), target = f.target ?: target(f))

    private fun origin(f: Flow): FlowOrigin = when {
        f.route.kernel != null -> FlowOrigin(key = "other", kind = FlowOriginKind.Rivulet)
        !f.app.isNullOrBlank() -> FlowOrigin(key = f.app!!, kind = FlowOriginKind.App)
        !f.process.isNullOrBlank() -> FlowOrigin(key = f.process!!, kind = FlowOriginKind.System)
        else -> FlowOrigin(key = "unknown", kind = FlowOriginKind.System)
    }

    private fun target(f: Flow): FlowTarget {
        val host = f.domain ?: HostPort.split(f.destination).first
        return when {
            f.domain != null -> FlowTarget(host = host, key = f.registrableDomain ?: host, kind = FlowTargetKind.Domain)
            private(host) -> FlowTarget(host = host, key = "lan", kind = FlowTargetKind.Lan)
            else -> FlowTarget(host = host, key = host, kind = FlowTargetKind.Address)
        }
    }

    private fun private(a: String): Boolean =
        a.startsWith("10.") || a.startsWith("192.168.") || a.startsWith("127.") || a.startsWith("169.254.") ||
            Regex("^172\\.(1[6-9]|2\\d|3[01])\\.").containsMatchIn(a) || a.startsWith("fd") || a.startsWith("fe80") || a == "::1"

    private fun page(list: FlowList, page: FlowPage): FlowList {
        var flows = when (page.scope) {
            dev.rivulet.control.FlowScope.Closed if SampleInsight.CLOSED_KEY in responses ->
                (responses[SampleInsight.CLOSED_KEY] as FlowList).flows
            dev.rivulet.control.FlowScope.Rejected if SampleInsight.REJECTED_KEY in responses -> (responses[SampleInsight.REJECTED_KEY] as FlowList).flows
            dev.rivulet.control.FlowScope.Closed -> list.flows.mapIndexed { i, f ->
                f.copy(
                    id = f.id + 1000, downloadRate = 0, uploadRate = 0, endedMs = now - i * 31_000L,
                    end = dev.rivulet.control.FlowEndInfo(reason = if (i == 3) dev.rivulet.control.FlowEndReason.IdleTimeout else dev.rivulet.control.FlowEndReason.Completed),
                    state = dev.rivulet.control.FlowState.Closed,
                )
            }
            dev.rivulet.control.FlowScope.Rejected -> list.flows.take(3).mapIndexed { i, f ->
                f.copy(
                    id = f.id + 2000, destination = "203.0.113.${90 + i}:443", domain = listOf("ads.example.com", "tracker.example.net", "pixel.example.org")[i],
                    registrableDomain = listOf("example.com", "example.net", "example.org")[i],
                    downloadRate = 0, uploadRate = 0, endedMs = now - i * 12_000L, state = dev.rivulet.control.FlowState.Rejected,
                    rejection = dev.rivulet.control.FlowRefusal(
                        cause = dev.rivulet.control.RejectCause.Rule, method = dev.rivulet.control.RejectMethod.Default, reason = "rule 4 (ads)",
                    ),
                )
            }
            else -> list.flows
        }
        page.filter?.id?.let { id -> flows = flows.filter { it.id == id } }
        page.filter?.networkId?.let { network -> flows = flows.filter { it.networkId == network } }
        page.filter?.service?.let { key -> flows = flows.filter { (it.target?.site?.key ?: it.registrableDomain) == key } }
        page.filter?.app?.let { app -> flows = flows.filter { it.app == app } }
        if (page.filter?.transferIssue == true) {
            flows = flows.filter { dev.rivulet.app.logic.transferEvidence(it.transfer).isNotEmpty() }
        }
        page.filter?.outbound?.let { tag -> flows = flows.filter { it.route.outbound == tag } }
        if (page.scope == dev.rivulet.control.FlowScope.Closed) {
            page.sinceMs?.let { since -> flows = flows.filter { (it.endedMs ?: 0) >= since } }
            page.untilMs?.let { until -> flows = flows.filter { (it.endedMs ?: 0) < until } }
        }
        if (page.sort == FlowSort.Rate) flows = flows.sortedByDescending { it.uploadRate + it.downloadRate }
        flows = flows.map(::placed)
        return FlowList(flows = flows.drop(page.offset.toInt()).take(page.limit.toInt()), total = if (page.scope == dev.rivulet.control.FlowScope.Closed || page.filter != null) flows.size.toLong() else list.total)
    }

    private fun responses(now: Long): Map<String, Any> {
        fun latency(tag: String, ms: Long?, us: Boolean = true) = appleLatency(tag, ms, now - 120_000, us)
        val state = RuntimeState(
            components = SampleEndpoints.components(now, broken = false),
            subscriptions = mapOf("airport" to SOURCE_NODES.map { SubscriptionNode(insecure = it == SOURCE_NODES.first(), name = it, protocol = "trojan") }),
            latency = mapOf(
                // The Mac sample's figures (`SampleKernel.responses`), so both apps' screenshots match.
                "tokyo-naive" to latency("tokyo-naive", 86), "tokyo-snell6" to latency("tokyo-snell6", 71),
                "hk-naive" to latency("hk-naive", 284), "sg-naive" to latency("sg-naive", 312, us = false),
                "us-naive" to latency("us-naive", null), "direct" to latency("direct", 4),
            ),
            mode = "rule",
            selectors = mapOf("proxy" to "tokyo-naive", "udp" to "tokyo-snell6", "airport" to SOURCE_NODES[0]),
            groups = mapOf(
                "proxy" to GroupStatus(
                    inUse = true, kind = GroupKind.Selector, manual = true, members = listOf("tokyo-naive", "tokyo-snell6", "hk-naive", "sg-naive", "us-naive"),
                    tcp = "tokyo-naive", udp = "tokyo-snell6",
                ),
                "udp" to GroupStatus(inUse = true, kind = GroupKind.Selector, manual = true, members = listOf("tokyo-snell6", "direct"), tcp = "tokyo-snell6", udp = "tokyo-snell6"),
                // The faster of two, probed a minute ago (the Mac sample's).
                "auto" to GroupStatus(
                    inUse = true, kind = GroupKind.Urltest, lastProbeMs = now - 60_000, manual = false,
                    members = listOf("hk-naive", "sg-naive"), tcp = "hk-naive", udp = "hk-naive",
                ),
                "airport" to GroupStatus(
                    inUse = false, kind = GroupKind.Selector, manual = true, members = SOURCE_NODES, tcp = SOURCE_NODES[0], udp = SOURCE_NODES[0],
                ),
            ),
        )
        val fileRules: List<JsonElement> = listOf(
            json("name" to "global mode", "mode" to "global", "to" to "proxy"),
            json("name" to "example sites", "domain_suffix" to listOf("example.com"), "to" to "proxy"),
            json("name" to "private addresses", "ip_is_private" to true, "to" to "direct"),
            json("name" to "ads", "rule_set" to listOf("ads"), "action" to "reject"),
            json("name" to "cn sites", "rule_set" to listOf("cn"), "to" to "direct"),
            json("name" to "udp", "network" to listOf("udp"), "not" to json("port" to 53), "to" to "udp"),
            json("name" to "direct mode", "mode" to listOf("direct"), "to" to "direct"),
            json("domain_keyword" to listOf("tracker"), "action" to "reject", "method" to "drop", "disabled" to true),
            json("name" to "old example", "domain" to listOf("www.example.com"), "to" to "direct"),
            json("name" to "google", "domain_suffix" to listOf("google.com"), "to" to "auto"),
        )
        val config = json(
            "nodes" to SAMPLE_NODES,
            "groups" to SAMPLE_GROUPS + SAMPLE_AUTO,
            "subscriptions" to listOf(SAMPLE_SOURCE),
            "endpoints" to SampleEndpoints.configured,
            "rules" to fileRules, "final" to "proxy",
            "rule_sets" to listOf(
                json("name" to "cn", "type" to "remote", "url" to "https://example.com/rules/cn.srs", "format" to "binary"),
                json("name" to "ads", "type" to "remote", "url" to "https://example.com/rules/ads.srs", "format" to "binary", "download_detour" to "proxy"),
                json("name" to "lan", "type" to "local", "path" to "rules/lan.json", "format" to "source"),
            ),
        )
        // The temporary rule an overlay appended, in effect but not in the file.
        val temporaryRule = json("name" to "example.org 临时直连", "domain" to listOf("example.org"), "to" to "direct")
        val effective = JsonObject(config + ("rules" to JsonArray(fileRules + temporaryRule)))
        val overlay = Overlay(
            actor = "Android App", createdAtMs = now - 8 * 60_000, expiresAtMs = now + 52 * 60_000, id = 3,
            note = "example.org 临时直连",
            ops = JsonArray(listOf(json("op" to "insert_rule", "section" to "rules", "value" to temporaryRule))),
        )
        fun hit(i: Long, name: String?, n: Long, ago: Long?) = RuleHit(hits = n, index = i, lastHitMs = ago?.let { now - it }, name = name)
        val hits = RouteHits(
            final = HitCount(hits = 4_812, lastHitMs = now - 3_000),
            rules = listOf(
                hit(0, "global mode", 0, null), hit(1, "example sites", 1_204, 2_000), hit(2, "private addresses", 386, 40_000),
                hit(3, "ads", 2_917, 9_000), hit(4, "cn sites", 9_532, 1_000), hit(5, "udp", 611, 15_000),
                hit(6, "direct mode", 0, null), hit(7, null, 0, null), hit(8, "old example", 0, null),
                hit(9, "google", 214, 40_000), hit(10, "example.org 临时直连", 12, 300_000),
            ),
        )
        val noChange = Plan(
            affected = emptyList(), components = emptyList(), dnsRulesChanged = false, dnsSettingsChanged = false,
            routeRulesChanged = false, routeSettingsChanged = false,
        )
        val preview = Preview(
            affectedFlows = 0, baseGeneration = 52, diff = noChange,
            findings = listOf(
                RuleFinding(level = FindingLevel.Hint, message = "this rule applies only to IP targets", name = "private addresses", policy = "route", rule = 2),
                RuleFinding(
                    level = FindingLevel.Warning,
                    message = "rule 8 (old example) can never match: rule 1 (example sites) matches everything it does",
                    name = "old example", policy = "route", rule = 8, shadowedBy = 1, shadowedByName = "example sites",
                ),
            ),
        )
        val match = RuleSetMatch(
            matches = listOf(RuleSetHit(entry = 0, field = "domain_suffix", otherConditions = false, name = "cn", value = "example.com")),
            target = "www.example.com",
        )
        val info = DaemonInfo(
            features = listOf("tun", "tailscale"), generation = 52,
            profile = ProfileLocation(name = "日常", path = "config/profiles/日常.jsonc"),
            overlays = OverlaySummary(count = 1, nextExpiryMs = now + 52 * 60_000),
            startedAtMs = now - 5 * 3_600_000 - 12 * 60_000, version = "0.0.0",
        )
        val devices = listOf(
            "macbook" to "macOS", "iphone" to "iOS", "nas" to "linux", "tokyo-vps" to "linux", "office-pc" to "windows",
            "ipad" to "iOS", "pixel" to "android", "raspberrypi" to "linux", "old-mac" to "macOS", "apple-tv" to "tvOS",
        )
        val peers = devices.mapIndexed { i, (host, os) ->
            val online = i < 7
            val path = if (i < 5) TailscalePath.Direct else if (i < 7) TailscalePath.Relay else TailscalePath.Idle
            TailscalePeer(
                addresses = listOf("100.64.0.${i + 2}", "fd7a:115c:a1e0::${i + 2}"),
                directAddress = if (online && i < 5) "203.0.113.${i + 20}:41641" else null,
                exitNode = i == 2 || i == 3, exitNodeInUse = if (i == 3) true else null,
                hostname = host, id = "n$i", keyExpiryMs = if (i == 3) now + 120L * 86_400_000 else null,
                lastHandshakeMs = if (online) now - (i + 1) * 23_000L else null,
                lastSeenMs = if (online) null else now - i * 3_600_000L,
                latencyMs = when (path) {
                    TailscalePath.Direct -> listOf(4.2, 18.7, 2.9, 41.3, 23.6)[i]
                    TailscalePath.Relay -> 162.4 + i * 11
                    else -> null
                },
                name = "$host.example.ts.net", online = online, os = os, path = path,
                osVersion = listOf("15.2", "18.2", "Debian 12.8", "Ubuntu 24.04", "10.0.26100", "18.1", "15", null, "13.7", "18.2")[i],
                version = if (i == 7) null else "1.78.${i % 3}-t0123abcd-g4567ef8", postQuantum = if (online) i < 3 else null,
                relay = if (i >= 5 && online) "tok" else null, relayName = if (i >= 5 && online) "Tokyo" else null,
                rxBytes = if (online) (i + 1) * 3_200_000L else null, subnets = if (i == 2) listOf("192.168.1.0/24") else emptyList(),
                subnetsAccepted = i == 2, tags = if (i == 3) listOf("tag:server") else emptyList(),
                taildropTarget = if (i < 4 || i == 6) true else null, txBytes = if (online) (i + 1) * 900_000L else null,
            )
        }
        val ts = TailscaleStatus(
            configuredExitNode = "nas",
            exitNode = TailscaleExitNode(allowLanAccess = true, chosen = true, peer = "tokyo-vps.example.ts.net", selector = "tokyo-vps", usable = true),
            homeRelay = "tok", homeRelayName = "Tokyo", magicDnsSuffix = "example.ts.net",
            node = TailscaleNode(addresses = listOf("100.64.0.1", "fd7a:115c:a1e0::1"), hostname = "phone", name = "phone.example.ts.net", user = "me@example.com"),
            peers = peers,
            portMapping = TailscalePortMapping(externalAddress = "203.0.113.5:41641", natPmp = true, pcp = false, protocol = "nat-pmp", upnp = false),
            state = TailscaleState.Running, name = "ts",
            taildrop = TaildropStatus(enabled = true, toDirectory = false, waiting = 0),
        )

        // A minute of seconds, an hour of minutes and today's quarter hours.
        val s0 = now / 1000 * 1000
        val seconds = (0 until 60).map { i ->
            val boost = if (i > 48) 1.6e6 else 0.0
            TrafficPoint(
                downloadedBytes = Traffic.wave(i, 1.4e6 + boost, 3.0e6, 6.0), intervalMs = 1000, timeMs = s0 - (59 - i) * 1000L,
                uploadedBytes = Traffic.wave(i, 6e4, 1.6e5, 5.0),
            )
        }.toMutableList()
        seconds[59] = seconds[59].copy(downloadedBytes = 4_210_000, uploadedBytes = 100_000)
        // The fastest second, which the running minute and quarter hour have seen.
        val fastDown = seconds.maxOf { it.downloadedBytes }
        val fastUp = seconds.maxOf { it.uploadedBytes }
        val m0 = now / 60_000 * 60_000
        // As the kernel reports them: the running interval has the bytes and the time so far.
        val ran = maxOf(1000L, now - m0)
        // Each point's fastest second, as the kernel keeps it: a burst well over the average.
        val minutes = (0 until 60).map { i ->
            val running = i == 59
            val share = if (running) ran / 60_000.0 else 1.0
            val down = Traffic.wave(i, 80e6, 160e6, 9.0)
            val up = Traffic.wave(i, 4e6, 9e6, 7.0)
            TrafficPoint(
                downloadedBytes = (down * share).toLong(), intervalMs = if (running) ran else 60_000, partial = running,
                peakDownloadRate = if (running) fastDown else down / 60 * (2 + i % 3), peakUploadRate = if (running) fastUp else up / 60 * 2,
                timeMs = m0 - (59 - i) * 60_000L, uploadedBytes = (up * share).toLong(),
            )
        }
        val quarters = mutableListOf<TrafficPoint>()
        var q = Traffic.localMidnight(now)
        var qi = 0
        while (q <= now) {
            val running = q + 900_000 > now
            val busy = (if (qi / 4 >= 8) 1.0 else 0.15) * (if (running) maxOf(1000L, now - q) / 900_000.0 else 1.0)
            val down = (Traffic.wave(qi, 0.4e9, 0.9e9, 5.0) * busy).toLong()
            val up = (Traffic.wave(qi, 2e7, 6e7, 4.0) * busy).toLong()
            // Most of it through the nodes, a little direct.
            val outbounds = listOf("tokyo-naive" to 0.78, "tokyo-snell6" to 0.1, "hk-naive" to 0.06, "direct" to 0.06)
                .associate { (name, share) -> name to TrafficBytes(downloadedBytes = (down * share).toLong(), uploadedBytes = (up * share).toLong()) }
            quarters += TrafficPoint(
                downloadedBytes = down, intervalMs = if (running) maxOf(1000L, now - q) else 900_000, outbounds = outbounds, partial = running,
                peakDownloadRate = if (running) fastDown else down / 900 * 6, peakUploadRate = if (running) fastUp else up / 900 * 4,
                split = split(down + up), timeMs = q, uploadedBytes = up,
            )
            q += 900_000
            qi += 1
        }
        val stats = Stats(
            activeFlows = 33, ownFlows = 2, downloadedBytes = 18_400_000_000,
            outbounds = listOf(
                OutboundStats(activeFlows = 18, downloadedBytes = 12_900_000_000, name = "tokyo-naive", uploadedBytes = 820_000_000),
                OutboundStats(activeFlows = 9, downloadedBytes = 3_100_000_000, name = "direct", uploadedBytes = 260_000_000),
                OutboundStats(activeFlows = 3, downloadedBytes = 1_700_000_000, name = "tokyo-snell6", uploadedBytes = 140_000_000),
                OutboundStats(activeFlows = 1, downloadedBytes = 700_000_000, name = "hk-naive", uploadedBytes = 50_000_000),
                OutboundStats(activeFlows = 2, downloadedBytes = 1_100_000_000, name = "ts", uploadedBytes = 380_000_000),
                OutboundStats(activeFlows = 1, downloadedBytes = 182_300_000, name = "wg", uploadedBytes = 24_600_000),
            ),
            residentBytes = 38_200_000, uploadedBytes = 1_270_000_000,
        )
        fun changes(vararg names: Pair<String, HistoryVerb>, rules: Boolean = false) = HistoryChanges(
            items = names.map { (name, change) ->
                HistoryChange(change = change, count = 1, kind = if (name == "proxy") HistoryKind.Group else HistoryKind.Node, names = listOf(name))
            },
            controlChanged = false, dnsRulesChanged = false, dnsSettingsChanged = false, latencyTestChanged = false,
            routeRulesChanged = rules, routeSettingsChanged = false, rulesMoved = false, subscriptionsChanged = false,
        )
        val history = listOf(
            HistoryEntry(appliedAtMs = now - 2 * 86_400_000, changes = changes("tokyo-naive" to HistoryVerb.Added, "proxy" to HistoryVerb.Added, rules = true), generation = 48, source = HistorySource.Startup),
            HistoryEntry(actor = "Android App", appliedAtMs = now - 30 * 3_600_000, changes = changes("hk-ss" to HistoryVerb.Added, "proxy" to HistoryVerb.Modified), generation = 49, source = HistorySource.Write),
            HistoryEntry(appliedAtMs = now - 6 * 3_600_000, changes = changes(rules = true), generation = 50, source = HistorySource.Apply),
            HistoryEntry(appliedAtMs = now - 5 * 3_600_000 - 12 * 60_000, changes = changes(), generation = 51, source = HistorySource.Startup),
            HistoryEntry(actor = "Android App", appliedAtMs = now - 21 * 60_000, changes = changes("tokyo-naive" to HistoryVerb.Modified), generation = 52, source = HistorySource.Write),
        )

        // Connections: a few named, sniffed and plain-address flows through the groups.
        data class Site(val domain: String?, val dest: String, val outbound: String, val reason: String, val down: Long, val up: Long)
        val sites = listOf(
            Site("www.example.com", "203.0.113.10:443", "tokyo-naive", "rule 2 (example sites)", 2_400_000, 48_000),
            Site("api.example.net", "203.0.113.24:443", "tokyo-naive", "rule 2 (example sites)", 310_000, 22_000),
            Site("cdn.example.org", "198.51.100.7:443", "tokyo-naive", "final", 1_250_000, 9_000),
            Site(null, "192.0.2.53:53", "direct", "rule 3 (private addresses)", 0, 0),
            Site("video.example.com", "203.0.113.80:443", "tokyo-naive", "rule 2 (example sites)", 0, 0),
            Site("mail.example.org", "198.51.100.25:993", "direct", "rule 5 (cn sites)", 1_200, 300),
            Site("git.example.net", "203.0.113.40:22", "tokyo-naive", "final", 0, 0),
            Site("time.example.com", "198.51.100.123:123", "tokyo-snell6", "rule 6 (udp)", 0, 0),
            // A second connection to the same place, merged with the first.
            Site("www.example.com", "203.0.113.10:443", "tokyo-naive", "rule 2 (example sites)", 64_000, 3_000),
        )
        val flows = sites.mapIndexed { i, s ->
            val viaGroup = s.outbound != "direct"
            val udp = s.dest.endsWith(":123") || s.dest.endsWith(":53")
            Flow(
                destination = s.dest, domain = s.domain, registrableDomain = s.domain?.let(::registrable),
                domainSource = s.domain?.let { if (i == 2) DomainSource.Sniff else DomainSource.Request },
                downloadRate = s.down, downloadedBytes = s.down * 37 + 120_000, generation = 52, id = 100L + i,
                inbound = "tun-in", network = if (udp) Network.Udp else Network.Tcp,
                route = RouteSummary(
                    outbound = s.outbound, reason = s.reason,
                    selectors = if (viaGroup) listOf(SelectorChoice(group = if (s.dest.endsWith(":123")) "udp" else "proxy", member = s.outbound)) else emptyList(),
                ),
                source = "172.19.0.1:${51000 + i}", startedMs = now - (i + 1) * 47_000L, uploadRate = s.up, uploadedBytes = s.up * 23 + 8_000,
            )
        }
        val explanation = json(
            "destination" to "www.example.com:443", "mode" to "rule", "network" to "tcp",
            "route" to json("outbound" to "tokyo-naive", "chain" to listOf("proxy", "tokyo-naive")),
            "trace" to json(
                "decision" to json("rule" to 1, "action" to json("route" to "proxy")),
                "events" to listOf(
                    json("event" to "rule", "rule" to 0, "result" to "missed", "reason" to "mode"),
                    json("event" to "rule", "rule" to 1, "result" to "matched", "name" to "example sites"),
                ),
            ),
        )
        val messages = listOf(
            LogLevel.Info to "rivulet started: generation 52",
            LogLevel.Info to "config applied: generation 52 (startup)",
            LogLevel.Info to "tailscale ts: running, 7 of 10 peers online",
            LogLevel.Warn to "rule set 'ads' not updated (connect: connection refused); keeping the cached version, retrying later",
            LogLevel.Info to "selector proxy: tokyo-naive",
            LogLevel.Info to "overlay 3 added by Android App: example.org 临时直连",
            LogLevel.Error to "us-naive: connect: timed out",
            LogLevel.Error to "us-naive: connect: timed out",
            LogLevel.Error to "us-naive: connect: timed out",
            LogLevel.Info to "config applied: generation 52 (overlay added)",
        )
        val logs = LogList(
            capacity = 1000,
            entries = messages.mapIndexed { i, (level, text) ->
                LogEntry(level = level, message = text, seq = i + 1L, timeMs = now - (messages.size - i) * 95_000L)
            },
            level = LogLevel.Info,
        )
        return mapOf(
            Methods.daemonInfo.name to info,
            Methods.stateGet.name to state,
            Methods.configGet.name to ConfigView(
                config = effective, file = FileLayer(config = config, fromFile = true, path = CONFIG_PATH, profile = "日常", text = CONFIG_TEXT),
                generation = 52, overlays = listOf(overlay),
            ),
            Methods.routeHits.name to hits,
            Methods.configSchema.name to schema,
            Methods.routePreview.name to RoutePreview(
                baseGeneration = 52,
                changed = listOf(
                    RouteChange(
                        after = RouteOutcome(name = "example sites", outbound = "proxy", rule = 1),
                        before = RouteOutcome(name = "cn sites", outbound = "direct", rule = 4), destination = "203.0.113.10:443",
                        domain = "www.example.com", flow = 100, network = Network.Tcp, scope = FlowScope.Active,
                    ),
                    RouteChange(
                        after = RouteOutcome(name = "example sites", outbound = "proxy", rule = 1),
                        before = RouteOutcome(name = "private addresses", outbound = "direct", rule = 2), destination = "203.0.113.24:443",
                        domain = "api.example.com", flow = 101, network = Network.Tcp, scope = FlowScope.Closed,
                    ),
                ),
                flows = 412,
            ),
            Methods.deviceGet.name to dev.rivulet.control.DeviceSettings(
                generation = 52,
                settings = json("proxy" to json("name" to "mixed-in", "port" to 7488), "endpoints" to SampleEndpoints.device(broken = false)),
            ),
            Methods.deviceSet.name to Version(generation = 53),
            Methods.configWrite.name to Version(generation = 53),
            Methods.configApply.name to Version(generation = 53),
            Methods.configRollback.name to Version(generation = 53),
            Methods.overlayAdd.name to OverlayAdded(generation = 53, id = 4),
            Methods.overlayRemove.name to Version(generation = 53),
            Methods.configPlan.name to preview,
            Methods.ruleSetMatch.name to match,
            Methods.tailscaleStatus.name to listOf(ts),
            Methods.tailscaleFileList.name to emptyList<TaildropFile>(),
            Methods.conclusionsList.name to emptyList<dev.rivulet.control.Conclusion>(),
            Methods.ruleSetList.name to ruleSets(now, failing = true),
            Methods.statsGet.name to stats,
            Methods.configHistory.name to history,
            Methods.overlayList.name to listOf(overlay),
            Methods.flowsList.name to FlowList(flows = flows, total = flows.size.toLong()),
            Methods.flowsClose.name to dev.rivulet.control.Closed(closed = 1),
            Methods.routeExplain.name to explanation,
            Methods.logsRead.name to logs,
            Methods.profileList.name to listOf(
                ProfileInfo(current = true, modifiedAtMs = now - 3_600_000, name = "日常", startup = true),
                ProfileInfo(current = false, modifiedAtMs = now - 86_400_000, name = "机场A", source = "https://sub.example.com/clash", updatedAtMs = now - 7_200_000),
                ProfileInfo(current = false, modifiedAtMs = now - 5 * 86_400_000, name = "测试"),
            ),
            Methods.profileSwitch.name to Version(generation = 53),
            Methods.subscriptionList.name to listOf(sourceStatus(now)),
            Methods.subscriptionUpdate.name to sourceStatus(now),
            Methods.configTakeover.name to Version(generation = 53),
            Methods.configHandBack.name to Version(generation = 53),
            Methods.managedUpdate.name to managed(now),
            Methods.configFacts.name to facts(),
            "traffic.history.second" to TrafficHistory(points = seconds, resolution = TrafficResolution.Second),
            "traffic.history.minute" to TrafficHistory(points = minutes, resolution = TrafficResolution.Minute),
            "traffic.history.quarter_hour" to TrafficHistory(points = quarters, resolution = TrafficResolution.QuarterHour),
        )
    }

    companion object {
        /** The statistics sample's targets by key, each with its outbounds. */

        /** `www.google.com:443`, or the address for a connection without a name. */
        private fun named(flow: Flow) = flow.domain?.let { "$it:${flow.destination.substringAfterLast(':')}" } ?: flow.destination

        /** What `route.explain` answers about [flow], read from its route. */
        fun explanation(flow: Flow): JsonElement {
            val route = flow.route
            val numbered = Regex("""rule (\d+)(?: \((.*)\))?""").matchEntire(flow.rejection?.reason ?: route.reason)
            val rule = numbered?.groupValues?.get(1)?.toInt()?.minus(1)
            val missed = (0 until (rule ?: 0)).map { i ->
                if (i == 0) json("event" to "rule", "rule" to i, "result" to "missed", "reason" to "mode") else json("event" to "rule", "rule" to i, "result" to "missed")
            }
            val matched = rule?.let { json("event" to "rule", "rule" to it, "result" to "matched", "name" to numbered.groupValues[2]) }
            val rejected = flow.rejection != null
            val action = if (rejected) json("reject" to "default") else json("route" to (route.selectors.firstOrNull()?.group ?: route.outbound))
            return json(
                "destination" to named(flow), "mode" to "rule", "network" to flow.network.raw,
                "route" to if (rejected) null else json("outbound" to route.outbound, "chain" to route.selectors.map { it.group } + route.outbound),
                "trace" to json("decision" to json("rule" to rule, "action" to action), "events" to missed + listOfNotNull(matched)),
            )
        }

        private const val STEPS = 6L

        /** A latency test that succeeded: the new connection's figure split into made-up stages,
         * and the unified one (a second request on that connection) when there is one. */
        /** The Mac sample's result (`SampleKernel.responses`): [ms] is the unified latency, the
         * new connection took about three round trips; microseconds as the kernel reports them,
         * none with [us] off (a result recorded before it did); no [ms] is a connect timeout. */
        fun appleLatency(tag: String, ms: Long?, at: Long, us: Boolean = true): LatencyResult {
            fun micro(v: Long) = if (us) v * 1000 + 372 else null
            if (ms == null) {
                return LatencyResult(
                    error = LatencyError(
                        code = dev.rivulet.control.ReasonCode.LatencyTimeout, kind = LatencyErrorKind.Timeout, message = "connect timed out after 5s",
                        params = mapOf("stage" to kotlinx.serialization.json.JsonPrimitive("connect"), "timeout_ms" to kotlinx.serialization.json.JsonPrimitive(5_000)),
                    ),
                    outbound = tag, testedAtMs = at, url = "http://www.gstatic.com/generate_204",
                )
            }
            return LatencyResult(
                coldMs = 3 * ms + 4, coldUs = micro(3 * ms + 4), outbound = tag, status = 204, testedAtMs = at,
                unifiedMs = ms, unifiedUs = micro(ms),
                segments = LatencySegments(
                    connectMs = 2 * ms, connectUs = micro(2 * ms), handshakeMs = 0, handshakeUs = if (us) 0 else null,
                    requestMs = ms, requestUs = micro(ms), resolveMs = 4, resolveUs = micro(4),
                ),
                url = "http://www.gstatic.com/generate_204",
            )
        }

        fun sampleLatency(tag: String, cold: Long, unified: Long?, at: Long): LatencyResult {
            val request = unified ?: (cold / 3)
            val handshake = (cold - request - 1) / 3
            return LatencyResult(
                coldMs = cold, outbound = tag, status = 204, testedAtMs = at, unifiedMs = unified,
                segments = LatencySegments(connectMs = cold - request - 1 - handshake, handshakeMs = handshake, requestMs = request, resolveMs = 1),
                url = "https://www.gstatic.com/generate_204",
            )
        }
        const val CONFIG_PATH = "/data/user/0/dev.rivulet.app/files/config.jsonc"
        const val CONFIG_TEXT = "{\n  // The sample configuration\n  \"outbounds\": []\n}\n"

        /** The sample's rule sets; with [failing], the ads list failed its last update. */
        fun ruleSets(now: Long, failing: Boolean) = listOf(
            RuleSetStatus(
                checkedAtMs = now - 3_600_000, entries = 1, format = "binary",
                items = RuleSetItems(domain = 12_480, domainKeyword = 30, domainRegex = 0, domainSuffix = 48_211, ipCidr = 0, sourceIpCidr = 0),
                nextUpdateMs = now + 20 * 3_600_000, result = RuleSetResult.NotModified, source = "https://example.com/rules/cn.srs",
                name = "cn", type = RuleSetType.Remote, updateIntervalMs = 86_400_000, updatedAtMs = now - 3 * 86_400_000,
            ),
            RuleSetStatus(
                category = if (failing) RuleSetErrorKind.Connect else null, checkedAtMs = now - 600_000, entries = 1,
                error = if (failing) "connect: connection refused" else null, format = "binary",
                items = RuleSetItems(domain = 3_102, domainKeyword = 0, domainRegex = 0, domainSuffix = 81_533, ipCidr = 0, sourceIpCidr = 0),
                nextUpdateMs = now + 50 * 60_000, result = if (failing) RuleSetResult.Failed else RuleSetResult.NotModified,
                source = "https://example.com/rules/ads.srs", name = "ads", type = RuleSetType.Remote,
                updateIntervalMs = 86_400_000, updatedAtMs = now - 2 * 86_400_000,
            ),
            RuleSetStatus(
                entries = 14, format = "source",
                items = RuleSetItems(domain = 0, domainKeyword = 0, domainRegex = 0, domainSuffix = 9, ipCidr = 5, sourceIpCidr = 0),
                path = "rules/lan.json", source = "rules/lan.json", name = "lan", type = RuleSetType.Local, updatedAtMs = now - 9 * 86_400_000,
            ),
        )

        /** Nodes of every kind, with made-up servers and secrets. */
        val SAMPLE_NODES: List<JsonElement> = run {
            fun node(name: String, type: String, server: String, vararg extra: Pair<String, Any?>) =
                json("name" to name, "type" to type, "server" to server, *extra)
            val tls = json("server_name" to "cdn.example.com")
            listOf(
                node("tokyo-naive", "naive", "tokyo.example.com:443", "username" to "alice", "password" to "correct-horse-battery", "tls" to tls),
                node("tokyo-snell6", "snell", "203.0.113.6:6160", "psk" to "snell-psk-sample", "version" to 6),
                node("hk-naive", "naive", "hk.example.com:443", "username" to "alice", "password" to "hk-password"),
                node("sg-naive", "naive", "sg.example.com:443", "username" to "alice", "password" to "sg-password"),
                node("us-naive", "naive", "us.example.com:443", "username" to "alice", "password" to "us-password"),
                node("hk-ss", "shadowsocks", "hk2.example.com:8388", "method" to "2022-blake3-aes-128-gcm", "password" to "c2FtcGxlLWtleS0xNg=="),
                node("sg-anytls", "anytls", "sg2.example.com:443", "password" to "anytls-sample", "tls" to tls),
                node("hk-vless", "vless", "hk3.example.com:443", "uuid" to "12345678-1234-4234-8234-123456789abc"),
                node("sg-hysteria2", "hysteria2", "sg3.example.com:443", "password" to "hysteria2-sample", "tls" to tls),
                node("home-socks", "socks", "192.168.1.10:1080", "username" to "bob", "password" to "socks-sample"),
                node("office-http", "http", "proxy.example.org:8080"),
            )
        }

        /** The sample node source's nodes after its cleaning, and as it downloaded them. */
        val SOURCE_NODES = listOf("airport/HK 01", "airport/HK 02", "airport/JP 01", "airport/SG 01", "airport/US 01")
        private val RAW_SOURCE_NODES = listOf("🇭🇰 香港 01", "HK 03 倍率2", "🇭🇰 香港 02", "🇯🇵 日本 01", "JP 02 x3", "US 01", "US 02 倍率5", "SG 01", "SG 01")

        val SAMPLE_SOURCE: JsonElement = json(
            "type" to "remote", "name" to "airport", "url" to "https://example.com/sub?token=REPLACE_ME",
            "process" to listOf(
                json("exclude" to "倍率|x[2-9]"),
                json("rename" to listOf(json("pattern" to "^🇭🇰 香港", "replace" to "HK"), json("pattern" to "^🇯🇵 日本", "replace" to "JP"))),
                json("dedupe" to true),
                json("sort" to "name"),
            ),
        )

        /** An automatic group: the fastest member. */
        val SAMPLE_AUTO: JsonElement = json("name" to "auto", "type" to "urltest", "members" to listOf("hk-naive", "sg-naive"))

        /** Runs cleaning steps on the raw nodes as the kernel would, for `subscription.preview`. */
        fun process(steps: List<ProcessStep>): List<ProcessEffect> {
            fun regex(p: String) = runCatching { Regex(p) }.getOrElse { throw RpcException(-32602, "invalid regex '$p'") }
            var names = RAW_SOURCE_NODES
            return steps.map { step ->
                val before = names
                when (step) {
                    is ProcessStep.Include -> regex(step.value).let { r -> names = names.filter { r.containsMatchIn(it) }; ProcessEffect.Include((before.size - names.size).toLong()) }
                    is ProcessStep.Exclude -> regex(step.value).let { r -> names = names.filterNot { r.containsMatchIn(it) }; ProcessEffect.Exclude((before.size - names.size).toLong()) }
                    is ProcessStep.Rename -> {
                        val rules = step.value.map { regex(it.pattern) to it.replace }
                        val changed = mutableListOf<NameChange>()
                        names = names.map { n ->
                            val out = rules.fold(n) { acc, (r, rep) -> r.replace(acc, rep) }
                            if (out != n) changed += NameChange(after = out, before = n)
                            out
                        }
                        ProcessEffect.Rename(RenameEffect(changed = changed, errors = 0))
                    }
                    is ProcessStep.Dedupe -> { names = names.distinct(); ProcessEffect.Dedupe((before.size - names.size).toLong()) }
                    is ProcessStep.Sort -> {
                        if (step.value == SortOrder.Name) names = names.sorted()
                        ProcessEffect.Sort(SortEffect(moved = before.zip(names).count { (a, b) -> a != b }.toLong(), order = step.value))
                    }
                }
            }
        }

        /** The sample node source's last update. */
        fun sourceStatus(now: Long): SubscriptionStatus {
            val gib = 1L shl 30
            return SubscriptionStatus(
                name = "airport", nextUpdateMs = now + 9 * 3_600_000, nodes = SOURCE_NODES.size.toLong(),
                process = process((SAMPLE_SOURCE as JsonObject)["process"]!!.let { dev.rivulet.control.RivuletJson.decodeFromJsonElement(kotlinx.serialization.builtins.ListSerializer(ProcessStep.serializer()), it) }),
                skipped = listOf(SubscriptionSkipped(code = ReasonCode.SubscriptionUnsupportedType, count = 2, example = "vmess://…", params = emptyMap(), reason = SkipReason.UnsupportedType)),
                type = RuleSetType.Remote, updateIntervalMs = 12 * 3_600_000, updatedMs = now - 3 * 3_600_000,
                userinfo = UserInfo(download = 61 * gib, expire = now / 1000 + 40 * 86_400, total = 200 * gib, upload = 3 * gib),
            )
        }

        /** Three subscriptions: one whose server refuses it, one near its end, and one whose provider
         * says nothing of what is left. */
        fun sources(now: Long): List<SubscriptionStatus> {
            val good = sourceStatus(now)
            val day = 86_400_000L
            return listOf(
                good.copy(category = RuleSetErrorKind.Http, checkedMs = now, code = ReasonCode.DownloadRefused, error = "HTTP 401", params = mapOf("status" to JsonPrimitive(401)), updatedMs = now - 5 * day),
                good.copy(name = "shop", updatedMs = now - 40 * 60_000, userinfo = UserInfo(download = 95L shl 30, expire = (now + 4 * day) / 1000 - 60, total = 100L shl 30)),
                good.copy(name = "office", userinfo = null),
            )
        }

        /** A provider's profile, for showing a managed configuration; [pending] before its first
         * download. The last check timed out; it runs on what it downloaded before. */
        fun managed(now: Long, pending: Boolean = false): ManagedStatus = ManagedStatus(
            checkedAtMs = if (pending) null else now - 20 * 60_000,
            failure = if (pending) null else ManagedFailure(
                category = RuleSetErrorKind.Timeout, code = ReasonCode.DownloadTimeout, error = "download timed out after 30s",
                nextAttemptMs = now + 4 * 60_000, params = mapOf("timeout_ms" to kotlinx.serialization.json.JsonPrimitive(30_000)),
            ),
            format = if (pending) null else dev.rivulet.control.ConfigImportFormat.Clash,
            pending = if (pending) ManagedPending(params = emptyMap(), reason = "waiting for the first download of https://example.com/profile") else null,
            report = if (pending) null else SampleImport.clash.report,
            source = "https://example.com/profile", updateIntervalMs = 12 * 3_600_000, updatedAtMs = if (pending) null else now - 2 * 3_600_000,
            userinfo = if (pending) null else dev.rivulet.control.UserInfo(download = 61L shl 30, expire = now / 1000 + 40 * 86_400, total = 200L shl 30, upload = 3L shl 30),
        )

        /** Why each manual group has its member: proxy kept the choice from before, udp's choice
         * (hk-naive) is gone so it took its first member, the source took its first node. */
        fun facts(): ConfigFacts {
            fun selected(key: String, value: String, source: FactSource, status: FactStatus = FactStatus.Active(dev.rivulet.control.Empty())) =
                ConfigFact(key = key, scope = FactScope.Device, source = source, status = status, value = FactValue.Text(value))
            val first = FactSource.Derived(FactInference(basis = emptyList(), reason = Reason(ReasonCode.ConfigFirstMember, emptyMap())))
            return ConfigFacts(
                facts = listOf(
                    selected("groups.proxy.selected", "tokyo-naive", FactSource.Explicit(FactLocation(document = FactDocument.RuntimeState, path = "/selectors/proxy"))),
                    selected(
                        "groups.udp.selected", "tokyo-snell6", first,
                        FactStatus.Invalid(Reason(ReasonCode.ConfigMemberMissing, mapOf("member" to kotlinx.serialization.json.JsonPrimitive("hk-naive")))),
                    ),
                    selected("subscriptions.airport.selected", SOURCE_NODES[0], first),
                ),
                generation = 52,
            )
        }

        /** Two manual groups, as a profile writes them (no type: a selector). */
        val SAMPLE_GROUPS: List<JsonElement> = listOf(
            json("name" to "proxy", "members" to listOf("tokyo-naive", "tokyo-snell6", "hk-naive", "sg-naive", "us-naive")),
            json("name" to "udp", "members" to listOf("tokyo-snell6", "direct")),
        )
    }
}

/** The registrable domain of the sample's names, whose public suffixes are all one label. */
private fun registrable(name: String): String? = name.split('.').takeIf { it.size >= 2 }?.takeLast(2)?.joinToString(".")
