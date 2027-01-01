package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.Format
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import dev.rivulet.app.BuildConfig
import dev.rivulet.app.logic.BoundPatch
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.Cleaning
import dev.rivulet.app.logic.Conclusions
import dev.rivulet.app.logic.ConfigSummary
import dev.rivulet.app.logic.DeviceShape
import dev.rivulet.app.logic.Duration
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.logic.FollowedFile
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.NetworkText
import dev.rivulet.app.logic.NodeMarks
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.RatePoint
import dev.rivulet.app.logic.ReasonText
import dev.rivulet.app.logic.TailscaleMerge
import dev.rivulet.app.logic.Traffic
import dev.rivulet.app.logic.UpdateLook
import dev.rivulet.control.AppRelease
import dev.rivulet.control.AppUpdate
import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionsQuery
import dev.rivulet.control.ConfigFacts
import dev.rivulet.control.ConfigView
import dev.rivulet.control.ConnectionPolicy
import dev.rivulet.control.ConnectionStatus
import dev.rivulet.control.DaemonInfo
import dev.rivulet.control.DeviceSettings
import dev.rivulet.control.DeviceUpdate
import dev.rivulet.control.Empty
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.EventKind
import dev.rivulet.control.FollowLeftOutCause
import dev.rivulet.control.FollowStatus
import dev.rivulet.control.GroupStatus
import dev.rivulet.control.HandBack
import dev.rivulet.control.KernelConnection
import dev.rivulet.control.KernelSignal
import dev.rivulet.control.LatencyResult
import dev.rivulet.control.LatencyTest
import dev.rivulet.control.LinkStatus
import dev.rivulet.control.LinkTarget
import dev.rivulet.control.ManagedStatus
import dev.rivulet.control.Methods
import dev.rivulet.control.Mode
import dev.rivulet.control.Network
import dev.rivulet.control.NetworkIdentity
import dev.rivulet.control.NetworkNaming
import dev.rivulet.control.NewOverlay
import dev.rivulet.control.Notice
import dev.rivulet.control.PlanRequest
import dev.rivulet.control.PlanTarget
import dev.rivulet.control.ProfileName
import dev.rivulet.control.ProfileQuery
import dev.rivulet.control.RpcException
import dev.rivulet.control.RpcMethod
import dev.rivulet.control.RuleSetResult
import dev.rivulet.control.RuleSetStatus
import dev.rivulet.control.RuntimeState
import dev.rivulet.control.Selection
import dev.rivulet.control.SubscriptionChange
import dev.rivulet.control.SubscriptionNode
import dev.rivulet.control.SubscriptionStatus
import dev.rivulet.control.SubscriptionUpdate
import dev.rivulet.control.TailscaleQuery
import dev.rivulet.control.TailscaleStatus
import dev.rivulet.control.Takeover
import dev.rivulet.control.TrafficPoint
import dev.rivulet.control.TrafficQuery
import dev.rivulet.control.TrafficResolution
import dev.rivulet.control.Update
import dev.rivulet.control.UpdatePhase
import dev.rivulet.control.UpdateSettings
import dev.rivulet.control.WifiNameReport
import dev.rivulet.control.WritePatch
import dev.rivulet.control.call
import dev.rivulet.control.configView
import dev.rivulet.control.expanded
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/** A change to a provider's configuration that waits for the user to agree: afterwards nothing
 * updates [fixedNodes] of its nodes any more. */
class TakeoverRequest(val fixedNodes: Long) {
    internal val answer = CompletableDeferred<Boolean>()

    val consequence: String
        get() = if (fixedNodes == 0L) Phrase.message("customize_nodes_update")
        else Phrase.message("customize_nodes_fixed", "count" to "$fixedNodes")

    fun answer(agreed: Boolean) {
        answer.complete(agreed)
    }
}

/** One line in "最近". */
data class RecentItem(val id: Int, val tone: Tone, val text: String, val actor: String?, val timeMs: Long) {
    enum class Tone { Temporary, Config, Quiet, Warning }
}

/**
 * What the app knows about the kernel, kept for the life of the process: the connection's
 * status, the runtime state, the configuration's outline and the last minute of traffic.
 * It subscribes only to the events something on screen needs; traffic only while a screen
 * (or the notification) shows it. The Android counterpart of the macOS App's `KernelStore`.
 */
class KernelStore private constructor(
    val connection: KernelConnection,
    private val scope: CoroutineScope,
    private val clock: () -> Long,
    /** The configuration this is about when it does not run: it has no figures, tests or temporary
     * changes, and selections only as the one in use, which the next start goes on with. */
    val profile: String?,
    /** The store of the configuration in use, for one of another. */
    private val live: KernelStore?,
    private val reads: Reads = Reads.Pages,
) {
    /** What a store keeps up to date. */
    enum class Reads {
        /** All that the pages show. */
        Pages,

        /** What goes on with no page open: the mode and the node in the notification, the network and
         * whether a rule asks for its name, the conclusions and the provider to ask again. */
        Notification,
    }

    constructor(connection: KernelConnection, scope: CoroutineScope, clock: () -> Long = System::currentTimeMillis) :
        this(connection, scope, clock, null, null)

    constructor(connection: KernelConnection, scope: CoroutineScope, reads: Reads) : this(connection, scope, System::currentTimeMillis, null, null, reads)

    /** The configuration [profile], which is not in use: the pages' models read and change it
     * through this as they do the one in use through its store, [live]. */
    constructor(profile: String, live: KernelStore, scope: CoroutineScope) :
        this(ProfileConnection(live.reaching(), profile), scope, live.clock, profile, live)

    /** Whether this is the configuration in use, which has figures, tests and selections. */
    val runs: Boolean get() = profile == null

    /** Whether its groups have a node chosen and another can be: the kernel runs it, or starts with it. */
    val picks: Boolean get() = runs || profile == live?.profileName

    /** Whether there is something to show: the kernel runs, or the configuration is one that needs none. */
    val shows: Boolean get() = !runs || status.isOpen

    /** Which configuration this is, for the pages that change one that does not run; null for the one that runs. */
    val about: String? get() = when (profile) {
        null -> null
        live?.profileName -> profile
        else -> "$profile · ${Phrase.message("profile_unused")}"
    }

    /** Why nothing can be changed here any more: the configuration was renamed, removed or put to
     * use while it was open. */
    var ended: String? by mutableStateOf(null)
        private set

    /** Stops asking about a configuration that is not there under its name any more, or is in use
     * now; goes on with null. */
    fun end(reason: String?) {
        ended = reason
        (connection as? ProfileConnection)?.end(reason)
    }

    /** The kernel's connection, or while it does not run what answers for it. */
    private fun reaching(): KernelConnection = object : KernelConnection by connection {
        override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P): R = this@KernelStore.call(method, params)

        override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P, timeoutMs: Long): R = this@KernelStore.call(method, params, timeoutMs)
    }

    private var ownStatus: ConnectionStatus by mutableStateOf(ConnectionStatus.Stopped)
    val status: ConnectionStatus get() = live?.status ?: ownStatus
    var info: DaemonInfo? by mutableStateOf(null)
        private set

    /** The networks the kernel remembers, by identifier (`network.list`), the current one
     * included: names for the networks events and findings name. */
    var networks: Map<String, NetworkIdentity> by mutableStateOf(emptyMap())
        private set

    /** Turns the kernel's conclusions into notifications; set by the app. */
    var conclusionSink: ConclusionSink? = null

    /** Whether the app may still ask to read Wi-Fi names; set by the app, null in tests. */
    var wifiNames: WifiNameAccess? by mutableStateOf(null)

    /** Whether the system lets the app reach the local network; set by the app, null in tests. */
    var localNetwork: LocalNetworkAccess? by mutableStateOf(null)
    var runtime: RuntimeState? by mutableStateOf(null)
        private set

    /** Counts what the kernel did that can send connections another way: a group uses another
     * member, the rules, the mode or the network changed. What it said of ways before is old. */
    var turns: Int by mutableIntStateOf(0)
        private set
    var summary: ConfigSummary by mutableStateOf(ConfigSummary())
        private set

    /** This device's settings (`device.get`), and the generation to change them against. */
    var device: DeviceSettings? by mutableStateOf(null)
        private set

    /** Whether [device] is what the kernel that answers now said, or the files while none runs,
     * not a kernel that has gone. */
    private var deviceCurrent by mutableStateOf(false)

    /** Whether device settings can be changed now: read as they are, no change in flight. */
    val deviceEditable: Boolean get() = (status.isOpen || stopped != null) && deviceCurrent && !deviceBusy

    /** A device change in flight. */
    var deviceBusy by mutableStateOf(false)
        private set
    var deviceError: String? by mutableStateOf(null)
        private set

    /** What the kernel's configuration schema says about each outbound and endpoint type. */
    var catalog: Catalog by mutableStateOf(Catalog.empty)
        private set
    private var catalogBuild: String? = null
    var tailscale: List<TailscaleStatus> by mutableStateOf(emptyList())
        private set

    /** The kernel that runs has said how its Tailscale endpoints are, or could not. */
    var tailscaleAsked by mutableStateOf(false)
        private set

    /** Outbounds being tested: those any round still waits for. */
    var testing: Set<String> by mutableStateOf(emptySet())
        private set

    /** Tests in flight, each with the outbounds it still waits for. Rounds can overlap (a
     * group's test and one of its members' alone), so an outbound stays in testing while any
     * round waits for it, as in the Apple apps' `KernelStore`. */
    private class Round(val id: Int, val waiting: MutableSet<String>)

    private val rounds = mutableListOf<Round>()
    private var lastRound = 0
    private var stateRead = 0L

    /** Counts the times testing ended. An order by latency reads it (and [sortingLatency]), so
     * the order changes once a round ends rather than under the finger with every result. */
    var latencyRound by mutableIntStateOf(0)
        private set

    /** The subscriptions' nodes by name, which the configuration does not have. */
    val imported: Map<String, SubscriptionNode> by derivedStateOf {
        runtime?.subscriptions.orEmpty().values.flatten().associateBy { it.name }
    }

    /** The subscription each node is from, also of nodes whose name does not say it. */
    private val subscriptionOwner: Map<String, String> by derivedStateOf {
        summary.subscriptions.flatMap { s -> nodesOf(s).map { it to s } }.toMap()
    }

    /** The subscription the node [tag] is from; null when it is the configuration's own. */
    fun sourceOf(tag: String): String? = subscriptionOwner[tag] ?: summary.subscriptions.firstOrNull { tag.startsWith("$it/") }

    /** The tag's last result, read without observing it: for orders by latency, which observe
     * [latencyRound] instead. */
    fun sortingLatency(tag: String): LatencyResult? = Snapshot.withoutReadObservation { runtime?.latency?.get(tag) }

    /** [tags] searched and put in order for a list of nodes. */
    fun arrange(tags: List<String>, search: String, order: NodeMarks.Order): List<String> {
        if (order == NodeMarks.Order.Latency) latencyRound
        return NodeMarks.arrange(tags, search, order, ::sortingLatency)
    }

    /** The last minute of seconds; what was last shown until it is read again. */
    var seconds: List<TrafficPoint> by mutableStateOf(emptyList())
        private set

    /** The seconds are of when a page last showed them, and are not read again yet. */
    private var secondsStand by mutableStateOf(false)

    /** Up to when the seconds are, when that is not now. */
    val secondsEndMs: Long? get() = seconds.lastOrNull()?.timeMs?.takeIf { secondsStand }

    var recent: List<RecentItem> by mutableStateOf(emptyList())
        internal set

    /** Bumped when the configuration in effect or the rule sets change; pages that show them
     * read it to load again. */
    val configVersion: Int get() = ownVersion + (live?.configVersion ?: 0)
    private var ownVersion by mutableStateOf(0)

    /** The kernel's conclusions that hold (`conclusions.list`), kept up to date by the
     * `conclusion_*` events: highest level first, then the latest first, as the kernel lists them. */
    var conclusions: List<Conclusion> by mutableStateOf(emptyList())
        private set

    /** The rule sets whose last update failed, with the kind of error when known. */
    var ruleSetFailures: Map<String, dev.rivulet.control.RuleSetErrorKind?> by mutableStateOf(emptyMap())
        private set

    /** A short message about the last failed action, shown until the next one. */
    var actionError: String?
        get() = if (live != null) live.actionError else ownError
        set(value) {
            if (live != null) live.actionError = value else ownError = value
        }
    private var ownError: String? by mutableStateOf(null)

    /** What a change waits for the user to confirm ([apply]). */
    var takeoverRequest: TakeoverRequest?
        get() = if (live != null) live.takeoverRequest else ownRequest
        private set(value) {
            if (live != null) live.takeoverRequest = value else ownRequest = value
        }
    private var ownRequest: TakeoverRequest? by mutableStateOf(null)

    /** The provider's profile while the configuration is managed (`managed.status`); null when
     * it is the user's own. */
    var managed: ManagedStatus? by mutableStateOf(null)
        private set

    /** `managed.update`, `config.takeover` or `config.hand_back` in flight. */
    var managedBusy by mutableStateOf(false)
        private set

    /** The paired devices (`link.status`); null until read, and from a kernel without the method. */
    var links: LinkStatus? by mutableStateOf(null)
        private set

    /** How the configuration in use follows another device's (`follow.status`); null when it is
     * this phone's own. */
    var follow: FollowStatus? by mutableStateOf(null)
        private set

    /** `follow.update` or `follow.stop` in flight. */
    var followBusy by mutableStateOf(false)
        private set

    /** Whether the configuration in use is another device's: only what was added here changes here. */
    val followed: Boolean get() = if (runs) follow != null else followedFile != null

    /** The file of a followed configuration, which has only what was added here; null when the
     * one in use follows none. */
    internal var followedFile: JsonElement? by mutableStateOf(null)
        private set

    /** Whether the node, endpoint or subscription in effect as [name] can be changed here. One
     * added here whose name the other device took is not what is in effect. */
    fun editable(name: String): Boolean = !followed || name in followedFile?.let(FollowedFile::added).orEmpty() &&
        follow?.leftOut.orEmpty().none { it.name == name && it.cause == FollowLeftOutCause.NameTaken }

    /** The type of the endpoint [name] added here to a followed configuration. */
    fun addedEndpointType(name: String): String = followedFile?.let { FollowedFile.endpoint(it, name) }.get("type").string.orEmpty()

    /** What 更多 says of the configuration while nothing runs: its name. */
    var profileName: String? by mutableStateOf(null)
        private set

    /** The path of the configuration's file, or null when there is none to write. */
    var configPath: String? by mutableStateOf(null)
        private set

    /** Keeps files beside the configuration. */
    var folder: ConfigFolder = ConfigFolder.Files

    /** Answers for the kernel while it does not run; null in tests without one. */
    var stopped: LinkCalls? = null

    /** A call about the configuration or this device's settings: to the kernel, or to what
     * answers for it while it does not run. */
    internal suspend fun <P, R> call(method: RpcMethod<P, R>, params: P, timeoutMs: Long? = null): R {
        stopped?.let { if (!status.isOpen) return it.call(method, params) }
        return if (timeoutMs == null) connection.call(method, params) else connection.call(method, params, timeoutMs)
    }

    /** The whole of `config.get`, however long. */
    internal suspend fun configView(): ConfigView = configView { call(Methods.configGet, it) }

    /** The file of the configuration [name] as it is, also one that cannot be used. */
    internal suspend fun text(name: String): String = when {
        live != null -> live.text(name)
        else -> stopped?.text(name) ?: connection.call(Methods.profileRead, ProfileName(name = name))
    }

    /** Reads the configuration the next start uses, while the kernel does not run. */
    suspend fun loadStopped() {
        if (status.isOpen || stopped == null) return
        loadConfig()
        loadFollow()
        loadManaged()
        if (!status.isOpen) loaded = true
        loadUpdate()
    }

    /** Node sources' state and what their cleaning did (`subscription.list`). */
    var subscriptions: List<SubscriptionStatus> by mutableStateOf(emptyList())
        private set

    /** What each source's last update changed, since the app has been watching. */
    var sourceChanges: Map<String, SubscriptionChange> by mutableStateOf(emptyMap())
        private set

    /** Sources being updated. */
    var sourceUpdating: Set<String> by mutableStateOf(emptySet())
        private set

    /** Those of which the kernel could not even be asked for an update, the last time. */
    var sourceUnasked: Set<String> by mutableStateOf(emptySet())
        private set
    var managedUnasked by mutableStateOf(false)
        private set

    /** The kernel's facts about the configuration in effect (`config.facts`): why each manual
     * group has the member it has. */
    var facts: ConfigFacts? by mutableStateOf(null)
        private set

    /** Receives each second of traffic while the home page is shown. */
    var home: HomeModel? = null
        set(value) {
            val before = trafficDemand
            field = value
            demandChanged(before)
        }

    /** Receives connection events while the connections page is shown. */
    var connections: ConnectionsModel? = null

    /** Receives log entries while the logs page is shown. */
    var logs: LogsModel? = null

    /** The newer version of the app, as the kernel has it; null where there is no source of updates,
     * and until it is known. */
    var update: UpdateLook? by mutableStateOf(null)
        private set

    /** The package that is here; it stays while the kernel only looks at it again. */
    var updateReady: UpdateLook.Ready? by mutableStateOf(null)
        private set

    /** The version to tell of: one that is here, or one that waits for the user, as the kernel
     * downloads by itself only where that costs nothing. */
    var updateNews: AppRelease? by mutableStateOf(null)
        private set

    /** Whether the kernel checks by itself. */
    var updatesDaily by mutableStateOf(false)
        private set

    /** Hears of [updateNews], also that there is none any more; set by the app. */
    var updateSink: ((AppRelease?) -> Unit)? = null

    /** Whether the phone is on a Wi-Fi that costs nothing; set by the app. */
    var freeNetwork: () -> Boolean = { true }

    /** The app's own version, set in tests. */
    internal var appVersion: String = BuildConfig.VERSION_NAME

    /** This build has no source of updates. */
    private var neverUpdates = false

    /** A version that is found is downloaded as well. */
    private enum class Fetch { No, IfFree, Yes }

    private var fetch = Fetch.No

    /** The user stopped the download. */
    private var cancelled = false

    /** Files sent and received over Tailscale. */
    val taildrop = TaildropModel(this, scope)

    private var listener: Job? = null
    private val demands = mutableSetOf<String>()
    private val pageKinds = mutableMapOf<String, Set<EventKind>>()
    private var recentId = 0

    fun start() {
        if (listener != null) return
        listener = scope.launch { connection.signals.collect(::handle) }
        updateSubscription()
        connection.start()
    }

    fun stop() {
        connection.stop()
    }

    /** Drops the connection and connects again at once, without waiting out the retry
     * delay: the VPN service calls it when the kernel is up. */
    fun reconnect() {
        connection.stop()
        connection.start()
    }

    // MARK: - Demand

    /** Marks something that shows traffic (a screen, the notification). Traffic is subscribed
     * while any is present. */
    fun setDemand(key: String, on: Boolean) {
        val before = trafficDemand
        if (on) demands += key else demands -= key
        demandChanged(before)
    }

    val trafficDemand: Boolean get() = demands.isNotEmpty() || home != null

    private fun demandChanged(before: Boolean) {
        val after = trafficDemand
        if (before == after) return
        updateSubscription()
        if (after) {
            if (status.isOpen) scope.launch { loadSeconds() }
        } else {
            secondsStand = true
        }
    }

    /** Asks for more event kinds while a page that shows them is on screen. */
    fun setPageKinds(key: String, kinds: Set<EventKind>) {
        val old = pageKinds[key] ?: emptySet()
        if (kinds.isEmpty()) pageKinds -= key else pageKinds[key] = kinds
        if (old != kinds) updateSubscription()
    }

    val wantedKinds: Set<EventKind>
        get() {
            val kinds = (if (reads == Reads.Pages) BASE_KINDS else NOTIFICATION_KINDS).toMutableSet()
            // Totals only: per-flow data is for the connections page, which asks for it.
            if (trafficDemand) kinds += EventKind.TrafficTotal
            pageKinds.values.forEach { kinds += it }
            return kinds
        }

    private fun updateSubscription() = connection.subscribe(wantedKinds)

    // MARK: - Derived

    fun current(): RatePoint = seconds.lastOrNull()?.let { Traffic.rate(it, clock()) } ?: RatePoint(0, 0.0, 0.0)

    /** The modes to offer: the kernel's own list, or one made from the configuration. */
    val modes: List<String>
        get() = runtime?.modes?.takeIf { it.isNotEmpty() } ?: summary.modes(runtime?.mode)

    /** Groups, manual and automatic, in configuration order, then any the configuration did
     * not list (node sources' own groups). */
    val groups: List<String>
        get() {
            val r = runtime ?: return emptyList()
            val all = r.groups.keys + r.selectors.keys
            val known = summary.groups.filter { it in all }
            return known + all.filter { it !in known }.distinct().sorted()
        }

    /** Groups that are not a node source's own. */
    val ownGroups: List<String> get() = groups.filter { it !in summary.subscriptions }

    fun members(group: String): List<String> =
        runtime?.groups?.get(group)?.members.orEmpty()

    /** A subscription's nodes, whether or not it has a group of its name. */
    fun nodesOf(subscription: String): List<String> = runtime?.subscriptions?.get(subscription)?.map { it.name } ?: members(subscription)

    /** The member a group uses for TCP: the one chosen in a manual group. */
    fun selected(group: String): String? = runtime?.selectors?.get(group) ?: runtime?.groups?.get(group)?.tcp

    /** How a group chooses and what it uses (`state.get.groups`). */
    fun groupStatus(group: String): GroupStatus? = runtime?.groups?.get(group)

    /** Whether a tap on a member switches the group to it. */
    fun isManual(group: String): Boolean = groupStatus(group)?.manual ?: (runtime?.selectors?.containsKey(group) == true)

    /** A member's name as its source's cleaning made it, else the tag. */
    fun memberName(tag: String): String = imported[tag]?.let { it.label ?: Cleaning.short(tag, subscriptionOwner[tag].orEmpty()) } ?: tag

    /** The latency of what a group currently leads to, following nested groups. */
    fun latency(tag: String): LatencyResult? {
        var t = tag
        repeat(8) {
            runtime?.latency?.get(t)?.let { return it }
            t = runtime?.selectors?.get(t) ?: return null
        }
        return null
    }

    /** The node a tag leads to now, following nested groups. */
    fun node(tag: String): String {
        var t = tag
        repeat(8) { t = selected(t) ?: return t }
        return t
    }

    /** Where most of the traffic goes now: the node, and the groups on the way to it. */
    val mainRoute: List<String>
        get() = generateSequence(summary.exit(runtime?.mode)) { selected(it) }.take(8).toList()

    /** The group that a tap on the node [tag] chooses it in, on every page that is not a group's own:
     * the first on the main route that has it and lets the user choose, or else the first of all that does. */
    fun choice(tag: String): String? = (mainRoute + ownGroups).firstOrNull { isManual(it) && tag in members(it) }

    /** Whether [tag] is marked among the members of [group]; on a page without one, where it is the
     * node most goes by, or in use in the group a tap chooses it in. */
    fun chosen(tag: String, group: String?): Boolean = picks &&
        if (group != null) selected(group) == tag else mainRoute.lastOrNull() == tag || choice(tag)?.let(::selected) == tag

    /** The group the user picks nodes in, which a new subscription goes into: the last one with a
     * choice on the main route, or the first with one. */
    val pickedGroup: String?
        get() = mainRoute.takeWhile { isManual(it) && it !in summary.subscriptions }.lastOrNull() ?: ownGroups.firstOrNull(::isManual)

    fun isDirect(tag: String): Boolean = summary.roles[tag] == Catalog.Role.Direct

    val overlayCount: Long get() = info?.overlays?.count ?: 0

    /** When the kernel started; null for kernels too old to say. */
    val startedAtMs: Long? get() = info?.startedAtMs?.takeIf { it > 0 }

    val directOutbound: String? get() = summary.directOutbound

    /** A reconnect can reuse IDs from a previous kernel. */
    var connectionEpoch by mutableStateOf(0L)
        private set

    private var configRead = 0L
    var flowGeneration by mutableStateOf<Long?>(null)
        private set
    private var flowStateReady by mutableStateOf(false)

    private fun invalidateFlowRoles() {
        configRead++
        flowGeneration = null
        flowStateReady = false
    }

    /** Only known node types and the kernel's imported member tags are proxy evidence. */
    fun flowRoles(): Map<String, Catalog.Role> {
        val roles = summary.roles.filter { (name, role) ->
            role != Catalog.Role.Node || summary.types[name] in catalog.types
        }.toMutableMap()
        if (!flowStateReady) return roles
        for (node in imported.keys) if (node !in summary.roles) roles[node] = Catalog.Role.Node
        return roles
    }

    fun directFor(row: FlowRow): String? =
        if (row.generation == flowGeneration) directFor(row.outbound) else null

    fun directFor(outbound: String): String? = outbound.takeIf { summary.roles[it] == Catalog.Role.Direct }

    // MARK: - Actions

    /** Reject actions from a stale menu or a previous selection. */
    fun selectFromInsight(group: String, from: String, to: String) {
        val g = groupStatus(group) ?: return
        if (!g.manual || g.kind != dev.rivulet.control.GroupKind.Selector || g.tcp != from || selected(group) != from || to !in g.members) return
        select(group, to)
    }

    fun select(group: String, member: String, policy: ConnectionPolicy? = null) {
        // An automatic group picks its own member.
        if (!picks || !isManual(group) || selected(group) == member) return
        fun show() {
            runtime = runtime?.let { it.copy(selectors = it.selectors + (group to member)) }
        }
        // The selector_changed event confirms it; show it at once.
        show()
        // The next start goes on with it when no kernel runs; no event tells of it then, and what
        // was read meanwhile may be from before it.
        perform(tr(S.couldn_t_switch_node), then = { if (!runs) show() }) {
            (live ?: this).call(Methods.selectorSelect, Selection(connectionPolicy = policy, group = group, member = member))
        }
    }

    /** Everything direct for ten minutes while the network's captive portal holds; the kernel
     * ends it early once the portal does. */
    fun captiveBypass() {
        perform(tr(S.temporary_direct_connection_failed)) { connection.call(Methods.captiveBypass) }
    }

    fun setMode(mode: String) {
        if (runtime?.mode == mode) return
        runtime = runtime?.copy(mode = mode)
        perform(tr(S.couldn_t_switch_mode), then = { loadState() }) { connection.call(Methods.modeSet, Mode(mode = mode)) }
    }

    /** Tests a group's members, or the given outbounds; every selector's members when empty. */
    fun test(outbounds: List<String>) {
        val id = ++lastRound
        rounds += Round(id, testTargets(outbounds).toMutableSet())
        updateTesting()
        perform(
            tr(S.latency_test_failed),
            // Selections the results changed arrive as events; the state catches any missed.
            then = { loadState() },
            failed = { finishTest(id) },
        ) {
            connection.call(Methods.outboundsTest, LatencyTest(outbounds = outbounds))
            finishTest(id)
        }
    }

    /** The outbounds testing [outbounds] measures, as the kernel expands them: groups stand for
     * their members, nested ones too; empty is every group's. */
    fun testTargets(outbounds: List<String>): List<String> {
        val found = LinkedHashSet<String>()
        fun visit(tag: String, depth: Int) {
            val m = members(tag)
            if (m.isEmpty() || depth > 8) found += tag else m.forEach { visit(it, depth + 1) }
        }
        outbounds.ifEmpty { groups }.forEach { visit(it, 0) }
        return found.toList()
    }

    /** A result from a `latency_tested` event: it answers the oldest round waiting for it (the
     * kernel runs a test asked for twice at once only once). */
    private fun tested(r: LatencyResult) {
        runtime = runtime?.let { it.copy(latency = it.latency + (r.outbound to r)) }
        rounds.firstOrNull { r.outbound in it.waiting }?.waiting?.remove(r.outbound)
        updateTesting()
    }

    /** A completed RPC may include probes the kernel discarded after a network or node
     * change. Only published results and state.get describe the current runtime. */
    private fun finishTest(id: Int) {
        rounds.removeAll { it.id == id }
        updateTesting()
    }

    private fun updateTesting() {
        val now = rounds.flatMapTo(HashSet()) { it.waiting }
        if (now == testing) return
        if (now.isEmpty()) latencyRound += 1
        testing = now
    }

    private fun perform(failure: String, then: suspend () -> Unit = {}, failed: () -> Unit = {}, body: suspend () -> Unit) {
        actionError = null
        scope.launch {
            try {
                body()
                then()
            } catch (e: Exception) {
                failed()
                actionError = "$failure${Format.colon}${message(e)}"
                if (runs) loadState() else loadConfig()
            }
        }
    }

    // MARK: - Updates of the app

    suspend fun loadUpdate() {
        if (neverUpdates) return
        runCatching { call(Methods.updateStatus, Empty()) }.getOrNull()?.let(::putUpdate)
    }

    private fun putUpdate(status: AppUpdate) {
        neverUpdates = status.phase == UpdatePhase.NoSource
        val look = UpdateLook.of(status, appVersion)
        update = look
        updatesDaily = status.daily
        if (look == UpdateLook.Checking) return
        updateReady = look as? UpdateLook.Ready
        val release = look?.release
        updateNews = release?.takeIf { look is UpdateLook.Ready || it.version == updateNews?.version || !freeNetwork() }
        if (look != null) updateSink?.invoke(updateNews)
        when (look) {
            is UpdateLook.Found -> when {
                fetch == Fetch.Yes || fetch == Fetch.IfFree && freeNetwork() -> fetchUpdate()
                else -> fetch = Fetch.No
            }
            is UpdateLook.Downloading, UpdateLook.Unknown -> {}
            else -> fetch = Fetch.No
        }
    }

    /** Looks for a newer version, and downloads it where that costs nothing. */
    fun checkUpdate() {
        fetch = Fetch.IfFree
        update = UpdateLook.Checking
        askUpdate(Methods.updateCheck)
    }

    fun fetchUpdate() {
        // Once: the kernel may have a reason not to.
        fetch = Fetch.No
        cancelled = false
        update?.release?.let { update = UpdateLook.Downloading(it, 0) }
        askUpdate(Methods.updateDownload)
    }

    fun cancelUpdate() {
        fetch = Fetch.No
        cancelled = true
        scope.launch { runCatching { call(Methods.updateCancel, Empty()) }.getOrNull()?.let(::putUpdate) }
    }

    fun checkDaily(on: Boolean) {
        updatesDaily = on
        scope.launch {
            runCatching { call(Methods.updateSet, UpdateSettings(daily = on)) }.getOrNull()?.let(::putUpdate) ?: loadUpdate()
        }
    }

    /** The kernel that runs answers at once and tells the rest with events. While none runs the
     * answer comes when it is done, and how far it is has to be asked for. A start of the VPN goes
     * first and ends it: the download goes on once the kernel is up. */
    private fun askUpdate(method: RpcMethod<Empty, AppUpdate>) {
        scope.launch {
            val alone = !status.isOpen
            val watch = if (alone) launch {
                while (true) {
                    delay(PROGRESS_MS)
                    val now = runCatching { call(Methods.updateStatus, Empty()) }.getOrNull() ?: continue
                    if (now.phase == UpdatePhase.Downloading || now.phase == UpdatePhase.Checking) putUpdate(now)
                }
            } else null
            val answer = runCatching { call(method, Empty()) }.getOrNull()
            watch?.cancel()
            if (answer != null) putUpdate(answer) else loadUpdate()
            if (alone && method == Methods.updateDownload && update is UpdateLook.Found && !cancelled) fetch = Fetch.Yes
        }
    }

    // MARK: - Signals

    fun handle(signal: KernelSignal) {
        when (signal) {
            is KernelSignal.Status -> {
                if (status.isOpen && !signal.status.isOpen) {
                    connectionEpoch++
                    deviceCurrent = false
                    deviceError = null
                    tailscale = emptyList()
                    tailscaleAsked = false
                    invalidateFlowRoles()
                    connections?.disconnected()
                }
                ownStatus = signal.status
                if (!signal.status.isOpen) {
                    stateRead++
                    rounds.clear()
                    updateTesting()
                    // 允许接入 lives in the kernel's memory.
                    if (links != null) putLinks(null)
                }
            }
            KernelSignal.Opened -> scope.launch { refreshAll() }
            is KernelSignal.Event -> when (val u = signal.update) {
                is Update.Lost -> if (status.isOpen) scope.launch { refreshAll() }
                is Update.Event -> apply(u.value)
                // Of other devices.
                is Update.There, is Update.Away -> {}
            }
        }
    }

    fun apply(notice: Notice) {
        val g = info?.generation
        if (g != null && notice.generation > g && notice.payload !is Notice.Payload.Traffic) {
            info = info?.copy(generation = notice.generation)
        }
        if (turnsWays(notice.payload)) turns++
        when (val p = notice.payload) {
            is Notice.Payload.TrafficTotal -> {
                // Samples still in flight after unsubscribing are dropped.
                if (!trafficDemand) return
                // Not after a gap: those in between are being read.
                if (!secondsStand) seconds = Traffic.appendSecond(seconds, p.value)
                home?.ingest(p.value)
            }
            is Notice.Payload.Traffic -> connections?.traffic(p.value.flows)
            is Notice.Payload.FlowOpened -> connections?.opened(p.value)
            is Notice.Payload.FlowClosed -> connections?.closed(p.value)
            is Notice.Payload.FlowRejected -> connections?.rejected(p.value)
            is Notice.Payload.Log -> logs?.received(p.value)
            is Notice.Payload.ModeChanged -> {
                runtime = runtime?.copy(mode = p.value.mode)
                addRecent(RecentItem.Tone.Quiet, tr(S.switched_to_mode, Labels.mode(p.value.mode)), null)
            }
            is Notice.Payload.SelectorChanged -> {
                val s = p.value
                if (runtime?.selectors?.get(s.group) != s.member) {
                    runtime = runtime?.let { it.copy(selectors = it.selectors + (s.group to s.member)) }
                }
                // The UDP member may follow; the state says which.
                scope.launch { loadState() }
                addRecent(RecentItem.Tone.Quiet, tr(S.switched_node, s.group, s.member), null)
            }
            is Notice.Payload.LatencyTested -> if (notice.generation >= (info?.generation ?: 0)) tested(p.value)
            is Notice.Payload.GroupSwitched -> {
                val sw = p.value
                val g = runtime?.groups?.get(sw.group)
                if (g != null) {
                    val next = if (sw.network == Network.Udp) g.copy(udp = sw.member) else g.copy(tcp = sw.member)
                    runtime = runtime?.let { it.copy(groups = it.groups + (sw.group to next)) }
                }
                scope.launch { loadState() }
            }
            is Notice.Payload.SubscriptionUpdated -> {
                sourceChanges = sourceChanges + (p.value.name to p.value)
                ownVersion += 1
                scope.launch {
                    // Its nodes, and the groups that have them.
                    loadState()
                    if (reads != Reads.Pages) return@launch
                    loadSubscriptions()
                    loadFacts()
                }
            }
            is Notice.Payload.SubscriptionFailed -> scope.launch { loadSubscriptions() }
            is Notice.Payload.ManagedFailed, is Notice.Payload.ManagedPending -> scope.launch { loadManaged() }
            is Notice.Payload.LinkChanged -> putLinks(p.value)
            is Notice.Payload.LinkViewed -> links?.let { l ->
                putLinks(l.copy(devices = l.devices.map { d -> if (d.id == p.value.device) d.copy(access = d.access?.copy(viewedAtMs = clock())) else d }))
            }
            is Notice.Payload.FollowChanged -> follow = p.value
            is Notice.Payload.ProfileChanged, is Notice.Payload.ProfileListChanged -> {
                ownVersion += 1
                scope.launch { loadInfo() }
            }
            is Notice.Payload.ConfigApplied -> {
                stateRead++
                invalidateFlowRoles()
                ownVersion += 1
                scope.launch {
                    loadInfo()
                    loadState()
                    loadConfig()
                    loadManaged()
                    if (reads != Reads.Pages) return@launch
                    loadFollow()
                    loadSubscriptions()
                    loadFacts()
                    home?.reload()
                }
            }
            is Notice.Payload.TailscaleStatus -> {
                val s = TailscaleMerge.apply(p.value, tailscale.firstOrNull { it.name == p.value.name })
                putTailscale(s)
                taildrop.statusChanged(listOf(s))
            }
            is Notice.Payload.UpdateChanged -> putUpdate(p.value)
            is Notice.Payload.TaildropReceived -> taildrop.received(p.value)
            is Notice.Payload.TaildropSending -> taildrop.track(p.value)
            is Notice.Payload.OverlayAdded, is Notice.Payload.OverlayRemoved, is Notice.Payload.OverlayExpired -> {
                ownVersion += 1
                scope.launch { loadInfo() }
            }
            is Notice.Payload.RuleSetFailed -> {
                ruleSetFailures = ruleSetFailures + (p.value.name to p.value.category)
                ownVersion += 1
            }
            is Notice.Payload.NetworkChanged -> {
                stateRead++
                info = info?.copy(network = p.value.network)
                scope.launch { loadState() }
                p.value.network?.let { networks = networks + (it.id to it) }
            }
            is Notice.Payload.NetworkNamed -> named(p.value)
            is Notice.Payload.ConclusionStarted -> {
                hold(p.value)
                conclusionSink?.started(p.value)
            }
            is Notice.Payload.ConclusionUpdated -> {
                hold(p.value)
                conclusionSink?.updated(p.value)
            }
            is Notice.Payload.ConclusionEnded -> {
                conclusions = conclusions.filter { it.key != p.value.key }
                conclusionSink?.ended(p.value)
            }
            is Notice.Payload.RuleSetUpdated -> {
                ruleSetFailures = ruleSetFailures - p.value
                ownVersion += 1
            }
            else -> Unit
        }
    }

    private fun turnsWays(p: Notice.Payload): Boolean = when (p) {
        is Notice.Payload.SelectorChanged, is Notice.Payload.GroupSwitched, is Notice.Payload.ModeChanged, is Notice.Payload.NetworkChanged,
        is Notice.Payload.ConfigApplied, is Notice.Payload.RuleSetUpdated, is Notice.Payload.SubscriptionUpdated,
        is Notice.Payload.OverlayAdded, is Notice.Payload.OverlayRemoved, is Notice.Payload.OverlayExpired, is Notice.Payload.OverlayInvalidated,
        -> true
        else -> false
    }

    /** An endpoint's status as an answer or event left it. */
    fun putTailscale(s: TailscaleStatus) {
        tailscale = if (tailscale.any { it.name == s.name }) tailscale.map { if (it.name == s.name) s else it } else tailscale + s
    }

    internal fun addRecent(tone: RecentItem.Tone, text: String, actor: String?) {
        recentId += 1
        recent = (listOf(RecentItem(recentId, tone, text, actor, clock())) + recent).take(RECENT_LIMIT)
    }

    // MARK: - Loading

    suspend fun refreshAll() {
        // First, so the catalog is read again when the kernel was replaced, and the logs start over.
        loadInfo()
        logs?.let { scope.launch { it.load() } }
        val jobs = mutableListOf(scope.async { loadState() }, scope.async { loadConfig() }, scope.async { loadManaged() }, scope.async { loadNetworks() }, scope.async { loadUpdate() })
        if (reads == Reads.Pages) jobs += listOf(
            scope.async { loadTailscale() }, scope.async { loadRuleSets() }, scope.async { loadSubscriptions() }, scope.async { loadFacts() },
            scope.async { loadLinks() }, scope.async { loadFollow() },
        )
        jobs.forEach { it.await() }
        if (status.isOpen) loaded = true
        // After the networks: a notification names the network it is about.
        loadConclusions()
        if (trafficDemand) loadSeconds()
        home?.reload()
        connections?.load()
    }

    suspend fun loadInfo() {
        val v = runCatching { connection.call(Methods.daemonInfo) }.getOrNull() ?: return
        info = v
        v.network?.let { networks = networks + (it.id to it) }
    }

    /** The kernel's conclusions; then the notifications are made to agree with them.
     * Events keep both since, an outage did not. */
    suspend fun loadConclusions() {
        val held = runCatching { connection.call(Methods.conclusionsList, ConclusionsQuery()) }.getOrNull() ?: return
        conclusions = held.sortedWith(Conclusions.LISTED)
        conclusionSink?.reconcile(conclusions)
    }

    private fun hold(c: Conclusion) {
        conclusions = (conclusions.filter { it.key != c.key } + c).sortedWith(Conclusions.LISTED)
    }

    suspend fun loadNetworks() {
        val list = runCatching { connection.call(Methods.networkList) }.getOrNull() ?: return
        networks = list.associateBy { it.id } + listOfNotNull(info?.network).associateBy { it.id }
    }

    private fun named(n: NetworkIdentity) {
        networks = networks + (n.id to n)
        if (info?.network?.id == n.id) info = info?.copy(network = n)
    }

    /** The network with identifier [id], as the kernel gives it. */
    fun network(id: String): NetworkIdentity? = info?.network?.takeIf { it.id == id } ?: networks[id]

    /** The name people see for the network with identifier [id], when the kernel knows it. */
    fun networkName(id: String): String? = network(id)?.let(NetworkText::name)

    /** Names a network, or drops its name (null or blank). */
    fun renameNetwork(id: String, name: String?) {
        val naming = NetworkNaming(name = name?.trim()?.ifEmpty { null }, network = id)
        // The event names it too; the answer covers a connection without events.
        perform(tr(S.rename_failed)) { named(connection.call(Methods.networkSetName, naming)) }
    }

    /** Reports the Wi-Fi name the app read for the current network [id]. */
    suspend fun reportWifiName(id: String, name: String?) {
        runCatching { connection.call(Methods.networkReportWifiName, WifiNameReport(network = id, wifiName = name)) }.getOrNull()?.let(::named)
    }

    /** The kernel's build, or its version when the build is unknown. */
    val kernelBuild: String? get() = info?.let { it.build.ifEmpty { it.version } }

    suspend fun loadState() {
        val read = ++stateRead
        val state = runCatching { connection.call(Methods.stateGet) }.getOrNull() ?: return
        if (read == stateRead) {
            runtime = state.expanded()
            flowStateReady = true
        }
    }

    suspend fun loadConfig() {
        if (live != null) return loadUnused(live)
        val request = ++configRead
        if (reads != Reads.Pages) {
            val config = runCatching { configView() }.getOrNull()?.config ?: return
            if (request == configRead) summary = ConfigSummary.of(config, catalog).way
            return
        }
        coroutineScope {
            // Only the outline is kept; the configuration can be large.
            val fresh = catalog.isEmpty || catalogBuild != kernelBuild
            val schema = if (fresh) async { runCatching { call(Methods.configSchema, Empty()) }.getOrNull() } else null
            val settings = async { runCatching { call(Methods.deviceGet, Empty()) }.getOrNull() }
            val view = async { runCatching { configView() }.getOrNull() }
            val outline = schema?.await()
            val v = view.await()
            val s = settings.await()
            if (request != configRead) return@coroutineScope
            if (outline != null) {
                catalog = Catalog.of(outline)
                catalogBuild = kernelBuild
            }
            if (s != null) {
                device = s
                deviceCurrent = true
            }
            if (v == null) return@coroutineScope
            if (status.isOpen) flowGeneration = v.generation
            adopt(v)
        }
    }

    private fun adopt(v: ConfigView) {
        summary = ConfigSummary.of(v.config, catalog)
        configPath = v.file.path.takeIf { v.file.fromFile }
        profileName = v.file.profile
        followedFile = v.file.config.takeIf(FollowedFile::follows)
        generation = v.generation
    }

    /** Reads again what a change made while no kernel runs to tell of it, or to a configuration
     * that is not in use. */
    internal suspend fun changed() {
        if (runs) loadStopped() else loadConfig()
        ownVersion += 1
    }

    /** The generation changes to this configuration start from. */
    private var generation: Long? = null

    /** Reads this configuration, which does not run: what there is to know of it is in it. */
    private suspend fun loadUnused(live: KernelStore) {
        val request = ++configRead
        if (live.catalog.isEmpty) live.loadConfig()
        val provider = runCatching { call(Methods.managedStatus, ProfileQuery()) }
        val v = runCatching { configView() }.getOrNull() ?: return
        val kept = if (picks) runCatching { live.call(Methods.stateGet, Empty()) }.getOrNull() else null
        if (request != configRead) return
        catalog = live.catalog
        device = live.device
        provider.onSuccess { managed = it }
        adopt(v)
        runtime = runtimeOf(v.config, v.subscriptions.orEmpty(), kept)
        loaded = true
    }

    /** What the pages show of the configuration was read. What was read before stays while it is read again. */
    var loaded by mutableStateOf(false)
        private set

    /** Something will tell, and has not yet: until then a page says of nothing that there is none. */
    val waits: Boolean get() = !loaded && (!runs || status.isOpen || stopped != null)

    /** Whether an endpoint waits for the user: not working on this device, a login, an
     * approval, or failing; "更多" carries a dot then. */
    val endpointsNeedUser: Boolean
        get() = summary.components.any {
            it.kind == Catalog.Kind.Endpoint && dev.rivulet.app.logic.EndpointText.needsUser(it, conclusions, tailscale, runtime, facts)
        }

    var proxyDraft: String? by mutableStateOf(null)
    private var pendingPort: Int? = null
    private var pendingSwitch: Boolean? = null

    /** The sheet may already be gone when the previous device write finishes. Keep only
     * the edits and apply them to the fresh settings, including the new generation. */
    fun finishProxy(enabled: Boolean? = null) {
        val port = proxyDraft?.trim()?.toIntOrNull()?.takeIf { it in 1..65535 }
        proxyDraft = null
        if (port != null) pendingPort = port
        if (enabled != null) pendingSwitch = enabled
        flushProxy()
    }

    private fun flushProxy() {
        if (!deviceEditable || (pendingPort == null && pendingSwitch == null)) return
        val settings = device?.settings ?: return
        val port = pendingPort
        val enabled = pendingSwitch
        pendingPort = null
        pendingSwitch = null
        if (enabled == null && (DeviceShape.proxyPort(settings) == null || port == DeviceShape.savedProxyPort(settings))) return
        setDevice(DeviceShape.proxy(enabled, settings, port))
    }

    /** Replaces device settings by item (`device.set`) against the generation they were read
     * at. When they changed elsewhere meanwhile, they are read again and nothing is applied. */
    fun setDevice(changes: Map<String, JsonElement>) {
        scope.launch { changeDevice(changes) }
    }

    /** [setDevice], and whether the kernel took it; [deviceError] says why not. */
    suspend fun changeDevice(changes: Map<String, JsonElement>): Boolean {
        val base = device?.generation ?: return false
        if (changes.isEmpty() || !deviceEditable) return false
        deviceBusy = true
        deviceError = null
        try {
            call(Methods.deviceSet, DeviceUpdate(baseGeneration = base, changes = JsonObject(changes)))
        } catch (e: RpcException) {
            deviceError = if (e.code == ErrorCode.GENERATION_CONFLICT) tr(S.settings_changed_elsewhere_and_were_reloaded) else message(e)
        } catch (e: Exception) {
            deviceError = message(e)
        }
        val taken = deviceError == null
        loadConfig()
        deviceBusy = false
        flushProxy()
        return taken
    }

    /** Reads every Tailscale endpoint's status; the Tailscale page also calls it every few
     * seconds, as latencies and traffic counters change without events. */
    suspend fun loadTailscale() {
        val epoch = connectionEpoch
        val read = runCatching { connection.call(Methods.tailscaleStatus, TailscaleQuery()) }.getOrNull()
        if (epoch != connectionEpoch) return
        tailscaleAsked = true
        tailscale = read ?: return
        // Files that arrived while the app was away.
        taildrop.statusChanged(tailscale)
    }

    /** Null when there is no provider; an error from a kernel without the method too. */
    suspend fun loadManaged() {
        managed = runCatching { call(Methods.managedStatus, ProfileQuery()) }.getOrNull()
    }

    suspend fun loadLinks() {
        runCatching { connection.call(Methods.linkStatus) }.getOrNull()?.let(::putLinks)
    }

    private fun putLinks(status: LinkStatus?) {
        links = status
    }

    suspend fun loadFollow() {
        follow = runCatching { call(Methods.followStatus, Empty()) }.getOrNull()
    }

    /** Asks the followed device for a newer version now (`follow.update`). */
    fun updateFollow() = following(tr(S.check_failed)) { follow = connection.call(Methods.followUpdate, Empty(), 40_000) }

    /** Makes the configuration [name] an ordinary one of this phone (`follow.stop`). */
    fun stopFollowing(name: String) = following(tr(S.couldn_t_stop_following)) {
        connection.call(Methods.followStop, ProfileName(name = name))
        loadFollow()
        loadConfig()
        ownVersion += 1
    }

    private fun following(failure: String, body: suspend () -> Unit) {
        if (followBusy) return
        followBusy = true
        actionError = null
        scope.launch {
            try {
                body()
            } catch (e: Exception) {
                actionError = "$failure${Format.colon}${message(e)}"
                loadFollow()
            }
            followBusy = false
        }
    }

    /** Stops letting [device] look at this phone (`link.disallow`). */
    fun disallow(device: String) = perform(tr(S.change_failed), then = { loadLinks() }) { connection.call(Methods.linkDisallow, LinkTarget(device)) }

    suspend fun loadSubscriptions() {
        runCatching { call(Methods.subscriptionList, ProfileQuery()) }.getOrNull()?.let { subscriptions = it }
    }

    suspend fun loadFacts() {
        if (!runs) return
        runCatching { connection.call(Methods.configFacts) }.getOrNull()?.let { facts = it }
    }

    fun subscription(name: String): SubscriptionStatus? = subscriptions.firstOrNull { it.name == name }

    /** Checks the provider now (`managed.update`). */
    fun updateManaged() {
        if (managed == null || managedBusy) return
        managedBusy = true
        managedUnasked = false
        actionError = null
        scope.launch {
            val shown = launch { delay(SHOWN_MS) }
            try {
                managed = call(Methods.managedUpdate, ProfileQuery(), 60_000)
            } catch (e: Exception) {
                actionError = tr(S.update_failed_reason, message(e))
                managedUnasked = true
                loadManaged()
            }
            // The one in use says so with an event.
            if (!runs || !status.isOpen) {
                loadConfig()
                ownVersion += 1
            }
            shown.join()
            managedBusy = false
        }
    }

    /**
     * Sends a change where it belongs: into the file ([path] when it has to be that one), or for
     * [duration] under [note]. The first one to a provider's configuration makes it the user's own,
     * after asking: false when they would rather not, and nothing has changed then. Throws when the
     * kernel refuses it. The temporary change it makes lasting, [replaces], ends with it.
     */
    suspend fun apply(p: BoundPatch, duration: Duration = Duration.Hour, note: String? = null, path: String? = null, replaces: Long? = null): Boolean =
        made(p, duration, note, path, replaces) != null

    /** A change that was made: the [version] of the configuration it wrote, and the same as
     * [generation] when that is what takes it back. A temporary one says itself how, and a
     * provider's stays with the provider no more. With [followsAgain] nothing of the user's own was
     * left in the rules, so that the kernel made the configuration follow its provider again. */
    class Made(val generation: Long?, val version: Long? = generation, val followsAgain: Boolean = false)

    /** [apply], which says what it made; null when they would rather not. */
    suspend fun made(p: BoundPatch, duration: Duration = Duration.Hour, note: String? = null, path: String? = null, replaces: Long? = null): Made? = when (p.target) {
        PlanTarget.Takeover -> makeOwn(p.json, p.generation, p.policy, replaces)?.let { Made(null, version = it) }
        PlanTarget.Write -> {
            val own = managed == null
            val written = call(Methods.configWrite, WritePatch(actor = ACTOR, baseGeneration = p.generation, basePath = path, connectionPolicy = p.policy, patch = p.json, replacesOverlays = replaces?.let(::listOf)))
            if (own) loadManaged()
            Made(written.generation, followsAgain = own && managed != null)
        }
        else -> {
            call(Methods.overlayAdd, NewOverlay(actor = ACTOR, baseGeneration = p.generation, connectionPolicy = p.policy, expiresInMs = duration.ms, note = note, patch = p.json))
            Made(null)
        }
    }

    /** Makes a provider's configuration the user's own (`config.takeover`), after asking, with
     * [patch] made in the same change: the nodes it names then still come from the subscription.
     * The version it made, or null when they would rather not. */
    private suspend fun makeOwn(patch: String?, base: Long?, policy: ConnectionPolicy? = null, replaces: Long? = null): Long? {
        if (managedBusy || takeoverRequest != null) return null
        val plan = runCatching {
            call(Methods.configPlan, PlanRequest(variant = PlanRequest.Variant.Patch(patch ?: "[]"), target = PlanTarget.Takeover))
        }.getOrNull()
        val request = TakeoverRequest(plan?.takeover?.fixedNodes ?: 0)
        takeoverRequest = request
        val agreed = try {
            request.answer.await()
        } finally {
            takeoverRequest = null
        }
        if (!agreed) return null
        managedBusy = true
        actionError = null
        return try {
            val made = call(Methods.configTakeover, Takeover(actor = ACTOR, baseGeneration = base, connectionPolicy = policy, patch = patch, replacesOverlays = replaces?.let(::listOf)))
            loadManaged()
            loadConfig()
            made.generation
        } finally {
            managedBusy = false
        }
    }

    /** Makes it the user's own with nothing else changed, from the configuration's menu. */
    fun customize() {
        scope.launch {
            try {
                if (makeOwn(null, if (runs) info?.generation else generation) != null) ownVersion += 1
            } catch (e: Exception) {
                actionError = tr(S.change_failed_reason, message(e))
            }
        }
    }

    /** Follows the provider whole again and drops what was changed since it became the user's own
     * (`config.hand_back`). */
    fun handBack() {
        if (managed != null || managedBusy) return
        managedBusy = true
        actionError = null
        scope.launch {
            try {
                call(Methods.configHandBack, HandBack(actor = ACTOR, baseGeneration = if (runs) info?.generation else generation))
                loadManaged()
                loadConfig()
                ownVersion += 1
            } catch (e: Exception) {
                actionError = tr(S.change_failed_reason, message(e))
            }
            managedBusy = false
        }
    }

    /** Downloads a node source again now (`subscription.update`). */
    fun updateSource(name: String) {
        if (name in sourceUpdating) return
        sourceUpdating = sourceUpdating + name
        sourceUnasked = sourceUnasked - name
        actionError = null
        scope.launch {
            val shown = launch { delay(SHOWN_MS) }
            try {
                val s = call(Methods.subscriptionUpdate, SubscriptionUpdate(name = name), 60_000)
                subscriptions = if (subscriptions.any { it.name == name }) subscriptions.map { if (it.name == name) s else it } else subscriptions + s
            } catch (e: Exception) {
                actionError = tr(S.couldn_t_update, name, message(e))
                sourceUnasked = sourceUnasked + name
                loadSubscriptions()
            }
            if (!runs) loadConfig()
            shown.join()
            sourceUpdating = sourceUpdating - name
        }
    }

    /** Failures from before the app was watching come from the list. */
    suspend fun loadRuleSets() {
        runCatching { connection.call(Methods.ruleSetList) }.getOrNull()?.let { readRuleSets(it) }
    }

    /** Keeps the failures in step with a rule set list; an event's error kind stays. */
    fun readRuleSets(sets: List<RuleSetStatus>) {
        ruleSetFailures = sets.filter { it.result == RuleSetResult.Failed }.associate { it.name to (it.category ?: ruleSetFailures[it.name]) }
    }

    suspend fun loadSeconds() {
        val h = runCatching { connection.call(Methods.trafficHistory, TrafficQuery(resolution = TrafficResolution.Second)) }.getOrNull()
        if (h != null) seconds = h.points.takeLast(60)
        secondsStand = !trafficDemand
    }

    companion object {
        /** The actor name written into the history for changes made here. */
        const val ACTOR = "Android App"
        const val RECENT_LIMIT = 20

        /** An answer that is there at once still shows that something was asked. */
        private const val SHOWN_MS = 700L

        /** How often a download is looked at while no kernel runs to tell of it. */
        private const val PROGRESS_MS = 500L

        val BASE_KINDS: Set<EventKind> = setOf(
            EventKind.ConfigApplied, EventKind.SelectorChanged, EventKind.ModeChanged, EventKind.LatencyTested,
            EventKind.RuleSetUpdated, EventKind.RuleSetFailed, EventKind.OverlayAdded, EventKind.OverlayRemoved,
            EventKind.OverlayExpired, EventKind.OverlayInvalidated, EventKind.TailscaleStatus,
            EventKind.TaildropReceived, EventKind.TaildropSending, EventKind.GroupSwitched, EventKind.SubscriptionUpdated,
            EventKind.SubscriptionFailed, EventKind.ManagedFailed, EventKind.ManagedPending, EventKind.ProfileChanged,
            EventKind.ProfileListChanged, EventKind.NetworkChanged, EventKind.NetworkNamed,
            EventKind.ConclusionStarted, EventKind.ConclusionUpdated, EventKind.ConclusionEnded,
            EventKind.LinkChanged, EventKind.LinkViewed, EventKind.FollowChanged, EventKind.UpdateChanged,
        )

        val NOTIFICATION_KINDS: Set<EventKind> = setOf(
            EventKind.ConfigApplied, EventKind.SelectorChanged, EventKind.ModeChanged, EventKind.GroupSwitched, EventKind.SubscriptionUpdated,
            EventKind.ManagedFailed, EventKind.ManagedPending, EventKind.NetworkChanged, EventKind.NetworkNamed,
            EventKind.ConclusionStarted, EventKind.ConclusionUpdated, EventKind.ConclusionEnded, EventKind.UpdateChanged,
        )

        /** What went wrong, in the words the text table has for the kernel's reason code; the
         * kernel's own when it gave none. */
        fun message(e: Throwable): String {
            val r = (e as? RpcException)?.error ?: return e.message ?: e.toString()
            return if (e.code == ErrorCode.FORBIDDEN && r.reasonCode == null) Phrase.reason("rpc.forbidden") else ReasonText.of(r)
        }
    }
}
