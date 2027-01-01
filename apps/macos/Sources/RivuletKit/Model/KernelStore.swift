import Foundation
import Observation
import RivuletControl

/// One line in "最近".
public struct RecentItem: Identifiable, Equatable, Sendable {
    public enum Tone: Sendable { case temporary, config, quiet, warning }
    public let id: Int
    public let tone: Tone
    public let text: String
    /// Who did it, when known: `你`, `App`, `自动`, or an account.
    public let actor: String?
    public let timeMs: UInt64
}

/// What the menu bar shows, kept for the life of the app. It subscribes only to the events
/// it needs; traffic only while something on screen shows it (``trafficDemand``).
@MainActor @Observable
public final class KernelStore {
    public var status: ConnectionStatus { live?.status ?? ownStatus }
    private var ownStatus: ConnectionStatus = .stopped
    /// Whether the connection has said anything yet: before that, whether a kernel runs is not known.
    public private(set) var heard = false
    /// Neither connected nor refused yet.
    public var reaching: Bool { status == .connecting || live == nil && !heard }
    /// The configuration this is about when that is not the one in use: it does not run, so
    /// it has no figures, tests, selections or temporary changes (``init(profile:of:)``).
    public let profile: String?
    /// The store of the configuration in use, for one of another.
    @ObservationIgnored private let live: KernelStore?
    /// An inactive profile shares the window showing it with the configuration in use.
    var showingWindow: WindowModel? { (live ?? self).window }
    public var said: Said? { showingWindow?.said }
    /// That configuration, providers' sections included; nil before it was read.
    public private(set) var configuration: JSONValue?
    /// Whether the configuration was read once: before that, what it does not have is not known.
    public private(set) var configurationRead = false
    /// Why what a configuration not in use holds could not be read, while nothing of it was.
    public private(set) var unread: String?
    @ObservationIgnored public private(set) var configurationGeneration: UInt64?
    /// The versions of a configuration not in use, the oldest first.
    public private(set) var versions: [HistoryEntry] = []
    /// Why nothing can be changed here any more: the configuration was renamed, removed or
    /// put to use while it was open.
    public private(set) var ended: String?
    public private(set) var info: DaemonInfo?
    /// The networks the kernel remembers, by identifier (`network.list`).
    public private(set) var networks: [String: NetworkIdentity] = [:]
    /// Asking to read Wi-Fi names (macOS).
    public let wifiNameAccess = WifiNameAccess()
    /// Told when the current network changes or becomes known (macOS reads its Wi-Fi name).
    @ObservationIgnored public var onNetwork: (@MainActor (NetworkIdentity?) -> Void)?
    /// The kernel's runtime state, without its `latency`: results are kept per outbound,
    /// so one arriving redraws only what shows that outbound (``latency(_:)``,
    /// ``measured(_:)``).
    public private(set) var runtime: RuntimeState?
    /// Counts what the kernel did that can send connections another way: a group uses another
    /// member, the rules, the mode or the network changed. What it said of ways before is old.
    public private(set) var turns = 0
    /// A source can own nodes without being a selector. Index once per state change,
    /// including names whose source prefix was shortened to fit a runtime tag.
    private(set) var subscriptionOwner: [String: String] = [:]
    private(set) var subscriptionProtocols: [String: String] = [:]
    private(set) var subscriptionInsecure: Set<String> = []
    public private(set) var summary = ConfigSummary()
    @ObservationIgnored var cachedInventory: NodeInventory?

    /// This device's settings (`device.get`), and the generation to change them against.
    public private(set) var device: DeviceSettings?
    /// A device change in flight.
    public private(set) var deviceBusy = false
    public private(set) var deviceError: String?
    /// The configuration file the kernel runs, when it runs from one.
    public private(set) var configPath: String?
    /// What the kernel's configuration schema says about each outbound and endpoint type.
    public private(set) var catalog = Catalog.empty
    /// The build the catalog was read from; another build re-reads it.
    @ObservationIgnored private var catalogBuild: String?
    public internal(set) var tailscale: [TailscaleStatus] = [] {
        didSet {
            tailscaleRead &+= 1
            prunePeerPings()
        }
    }
    @ObservationIgnored var tailscaleRead = 0
    @ObservationIgnored var pingTasks: [PeerPing.Key: Task<Void, Never>] = [:]
    var peerPings: [PeerPing.Key: PeerPing] = [:]
    /// Each outbound's latency as views read it, observed on its own (``LatencyCell``),
    /// made when first read.
    @ObservationIgnored private(set) var cells: [String: LatencyCell] = [:]
    /// The last result of each outbound, read without observing.
    @ObservationIgnored private var results: [String: LatencyResult] = [:]
    /// Tests in flight, each with the outbounds it still waits for. Rounds can overlap; an
    /// outbound is being tested while any of them waits for it.
    @ObservationIgnored private var rounds: [(id: Int, waiting: Set<String>)] = []
    @ObservationIgnored private var lastRound = 0
    @ObservationIgnored private var infoRead = 0
    @ObservationIgnored private var stateRead = 0
    @ObservationIgnored private var secondsRead = 0
    @ObservationIgnored private var configRead = 0
    public private(set) var flowGeneration: UInt64?
    private(set) var flowStateReady = false
    /// Whether everything was read since the connection opened.
    @ObservationIgnored public private(set) var isRead = false
    /// Results that arrived since the last write; they are written together.
    @ObservationIgnored private var pendingResults: [LatencyResult] = []
    @ObservationIgnored private var flushTask: Task<Void, Never>?
    /// How long results gather before they are written.
    @ObservationIgnored var latencyBatch: Duration = .milliseconds(100)
    @ObservationIgnored var sourceBatch: Duration = .milliseconds(250)
    @ObservationIgnored private var sourcesTask: Task<Void, Never>?
    #if os(macOS)
    @ObservationIgnored private var expiriesTask: Task<Void, Never>?
    #endif
    @ObservationIgnored private var roundChanged = false
    /// Counts the rounds of testing that ended with a changed result. An order by latency
    /// reads it (and ``sortingLatency(_:)``), so it changes once a round ends rather than
    /// under the pointer with every result.
    public private(set) var latencyRound = 0
    /// The last second's rates, and the last minute of seconds.
    public private(set) var seconds: [TrafficPoint] = []
    public internal(set) var recent: [RecentItem] = []
    /// The kernel was stopped on purpose (the service switched off): losing it is expected
    /// and no alarm, until it is back.
    public private(set) var stoppedOnPurpose = false
    #if os(macOS)
    /// Installs and starts the kernel as a system service; nil in previews and tests.
    @ObservationIgnored public var service: ServiceController?
    #endif
    /// The connection selected on the connections page, which "更改走向…" acts on.
    public internal(set) var focusedFlow: FlowRow?
    /// A short message about the last failed action, shown until the next one.
    public var actionError: String? {
        didSet { if let actionError { onFailed?(actionError) } }
    }
    /// Something that was asked for did not go well.
    @ObservationIgnored var onFailed: (@MainActor (String) -> Void)?
    /// Whether the kernel is on standby: it answers, but nothing listens or captures.
    public var standby: Bool { capture?.standby ?? info?.standby ?? false }
    /// Desired and observed device capture; nil when the kernel does not report it.
    public private(set) var capture: CaptureStatus?
    /// Whether the last capture change came from outside Rivulet.
    public private(set) var captureExternal = false
    /// A capture switch is in flight.
    public private(set) var captureBusy = false
    /// The provider's profile while the configuration is managed (`managed.status`); nil
    /// for one's own configuration.
    public private(set) var managed: ManagedStatus?
    /// `managed.update`, `config.takeover` or `config.hand_back` is in flight.
    public private(set) var managedBusy = false
    /// A change that needs the managed configuration taken over first, waiting for the
    /// user to confirm (``requestTakeover(then:)``).
    public var takeoverRequest: TakeoverRequest?
    /// The sheet open on top of the window, which then asks instead of it.
    package var takeoverSheet: UUID?
    /// The inbound the system proxy pointed at last, to use again.
    @ObservationIgnored private var proxyInbound: String?
    /// Outgoing file transfers by identifier, as their last event left them.
    public private(set) var transfers: [String: TaildropSending] = [:]
    /// Where received files go; nil leaves them waiting in the kernel's inbox (for
    /// `rivulet tailscale file get`, or until the app saves them).
    @ObservationIgnored public var taildropFolder: (@MainActor () -> URL?)?
    @ObservationIgnored private var transferOrder: [String] = []
    @ObservationIgnored private var collecting: Task<Void, Never>?
    @ObservationIgnored private var collectAgain = false
    /// Files that arrived while the app ran, newest last: who sent them, and where they
    /// were saved once they were.
    public private(set) var received: [ReceivedFile] = []
    /// Who sent the files that arrived, by name, until they are saved.
    @ObservationIgnored private var senders: [String: String] = [:]
    /// Files that could not be saved, not tried again until the folder changes.
    @ObservationIgnored private var unsaved: Set<String> = []

    @ObservationIgnored public let connection: any KernelConnection
    @ObservationIgnored public var onAlert: (@MainActor (Alert) -> Void)?
    /// A change made here is in effect: what it does, and the id of a temporary one to take it back.
    @ObservationIgnored public var onChanged: (@MainActor (String, UInt64?) -> Void)?
    /// Receives traffic and reconnects while the main window is open.
    @ObservationIgnored public weak var window: WindowModel? {
        didSet { demandChanged(before: oldValue != nil || !demands.isEmpty) }
    }
    @ObservationIgnored private var listener: Task<Void, Never>?
    @ObservationIgnored private var demands: Set<String> = []
    @ObservationIgnored private var recentID = 0
    @ObservationIgnored private var everOpened = false
    @ObservationIgnored private var disconnectAlert: Task<Void, Never>?
    /// Until when losing the kernel is expected: an upgrade hands over, the Mac woke up.
    @ObservationIgnored private var reconnectExpected = Date.distantPast
    @ObservationIgnored private var sleeping = false
    /// How long the kernel must be gone before ``Alert/disconnected(reason:)``.
    @ObservationIgnored public var disconnectGrace: Duration = .seconds(10)
    /// What holds now and needs the user (`attention.list`), kept up to date by the
    /// `attention_*` events: highest level first, then latest first, as the kernel lists it.
    public private(set) var attention: [AttentionItem] = []
    /// What coding agents changed lately and still holds (`agent.changes`), the latest first,
    /// kept up to date by `agent_changes`.
    public private(set) var agentChanges: [AgentChange] = []
    /// The one being put back.
    public private(set) var undoing: UInt64?
    /// How the app's own update stands (`update.status`), kept up to date by `update_changed`; nil
    /// without a source of updates.
    public private(set) var update: UpdateLook?
    /// The newer version that is here, also while the kernel checks for a still newer one.
    public private(set) var updateReady: AppRelease?
    /// Whether the kernel checks by itself.
    public private(set) var updatesDaily = false
    /// The version whose arrival was told.
    public private(set) var updateTold: String?
    /// Remembers it.
    @ObservationIgnored public var updateMemory: UserDefaults? {
        didSet { updateTold = updateMemory?.string(forKey: Self.toldKey) }
    }
    private static let toldKey = "toldUpdate"
    /// The version the notifications know of; `.some(nil)` is none.
    @ObservationIgnored private var updateNotice: String??
    /// The version of the app that runs.
    @ObservationIgnored public var appVersion = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0"
    /// The user asked: what the check finds is downloaded too, as the kernel does after its own.
    @ObservationIgnored private var fetchesUpdate = false
    /// The paired devices (`link.status`), kept up to date by `link_changed`; nil when the
    /// kernel has no such method.
    public private(set) var links: LinkStatus?
    @ObservationIgnored private var linksRead = 0
    /// How the configuration in use follows another device's (`follow.status`), kept up to
    /// date by `follow_changed`; nil when it does not.
    public private(set) var follow: FollowStatus?
    /// `follow.update` or `follow.stop` is in flight.
    public private(set) var followBusy = false
    public private(set) var followError: Obstacle?
    /// The file of a followed configuration, which has only what was added here; nil when the
    /// one in use follows none.
    private(set) var followedFile: JSONValue?
    /// The nodes, endpoints and subscriptions it adds.
    @ObservationIgnored private var added: Set<String> = []
    /// Answers for the kernel while it does not run (the phones).
    @ObservationIgnored public weak var stopped: LinkCalls?
    /// Opens a pane of the settings window (the app sets it; nil in previews and tests).
    @ObservationIgnored public var openSettings: (@MainActor (SettingsPane) -> Void)?
    /// Extra event kinds pages ask for while they are on screen.
    @ObservationIgnored private var pageKinds: [String: Set<EventKind>] = [:]

    /// The actor name written into the history for changes made here.
    #if os(macOS)
    public static let actor = "macOS App"
    #else
    public static let actor = "iOS App"
    #endif
    static let recentLimit = 20
    static let baseKinds: Set<EventKind> = [
        .configApplied, .selectorChanged, .groupSwitched, .modeChanged, .latencyTested, .ruleSetUpdated, .ruleSetFailed, .overlayAdded,
        .overlayRemoved, .overlayExpired, .overlayInvalidated, .tailscaleStatus, .taildropReceived,
        .taildropSending, .captureChanged, .managedFailed, .managedPending, .subscriptionUpdated, .subscriptionFailed,
        .profileChanged, .profileListChanged, .networkChanged, .networkNamed, .attentionRaised, .attentionUpdated, .attentionResolved,
        .agentChanges, .linkChanged, .linkViewed, .followChanged, .updateChanged,
    ]

    public init(connection: any KernelConnection) {
        self.connection = connection
        profile = nil
        live = nil
    }

    /// The configuration `profile`, which is not in use: the pages' models read and change it
    /// through this as they do the one in use through its store.
    public init(profile: String, of live: KernelStore) {
        connection = ProfileConnection(ConfigurationCalls(live), name: profile)
        self.profile = profile
        self.live = live
    }

    /// Whether a kernel runs this configuration, which has figures, tests and selections then:
    /// the one in use, unless none runs.
    public var runs: Bool { profile == nil && stopped?.isStopped != true }

    /// Stops asking about a configuration that is not there under its name any more, or is in
    /// use now.
    func end(_ reason: String?) {
        guard ended != reason else { return }
        ended = reason
        (connection as? ProfileConnection)?.end(reason)
    }

    private func loadConfiguration(of live: KernelStore) async {
        configRead += 1
        let request = configRead
        unread = nil
        if live.catalog.isEmpty { await live.loadCatalog(reloadConfig: false) }
        let connection = connection
        let v: ConfigView, provider: ManagedStatus?
        async let past = try? connection.call(Methods.configHistory)
        async let sourced: Void = sources.load()
        do {
            async let status = connection.call(Methods.managedStatus)
            async let view = connection.call(Methods.configGet)
            (v, provider) = try await (view, status)
        } catch {
            // What was read before stays.
            if request == configRead, configuration == nil { unread = Self.message(error) }
            return
        }
        // A kernel that keeps none of each configuration's own tells of the one in use.
        let own = await past?.filter { $0.profile == profile } ?? []
        await sourced
        guard request == configRead else { return }
        versions = own
        catalog = live.catalog
        device = live.device
        managed = provider
        configurationGeneration = v.generation
        configuration = v.config
        adopt(v)
        adopt(RuntimeState(of: v.config, subscriptions: v.subscriptions))
    }

    /// Its subscriptions, read with it.
    @ObservationIgnored public private(set) lazy var sources = ConfigSources(store: self)

    /// The generation changes to this configuration start from.
    private var generation: UInt64? { runs && !answersStopped ? info?.generation : configurationGeneration }

    public func start() {
        guard listener == nil else { return }
        let signals = connection.signals
        listener = Task { [weak self] in
            for await signal in signals {
                guard let self else { return }
                self.handle(signal)
            }
        }
        updateSubscription()
        Task { await connection.start() }
    }

    /// The service was just started: tries now, not after the wait that grew while there was
    /// no kernel. One still connected (a restart, an upgrade) is left alone.
    public func serviceStarted() {
        if !status.isOpen { reconnect() }
    }

    /// Drops the connection and connects again, for a changed socket path.
    public func reconnect() {
        Task {
            await connection.stop()
            await connection.start()
        }
    }

    // MARK: - Demand

    /// Marks something on screen that shows traffic (the popover, the menu bar speed, the
    /// main window). Traffic is subscribed while any is present.
    public func setDemand(_ key: String, _ on: Bool) {
        let before = trafficDemand
        if on { demands.insert(key) } else { demands.remove(key) }
        demandChanged(before: before)
    }

    private func demandChanged(before: Bool) {
        let after = trafficDemand
        guard before != after else { return }
        updateSubscription()
        if after {
            if status.isOpen { Task { await loadSeconds() } }
        } else {
            secondsRead += 1
            seconds = []
        }
    }

    public var trafficDemand: Bool { !demands.isEmpty || window != nil }

    /// Asks for more event kinds while a page that shows them is on screen.
    public func setPageKinds(_ key: String, _ kinds: Set<EventKind>) {
        let old = pageKinds[key] ?? []
        pageKinds[key] = kinds.isEmpty ? nil : kinds
        if old != kinds { updateSubscription() }
    }

    private var wantedKinds: Set<EventKind> {
        var kinds = Self.baseKinds
        // Totals only: per-flow data is for the connections page, which asks for it.
        if trafficDemand { kinds.insert(.trafficTotal) }
        for k in pageKinds.values { kinds.formUnion(k) }
        return kinds
    }

    private func updateSubscription() {
        // The set is read when the task runs, not when it is created: tasks started by
        // quick changes may run in any order, and each must send the latest set.
        Task { await connection.subscribe(wantedKinds) }
    }

    // MARK: - Derived

    public var current: RatePoint {
        guard let last = seconds.last else { return RatePoint(t: 0, down: 0, up: 0) }
        return Traffic.rate(last, now: UInt64(Date().timeIntervalSince1970 * 1000))
    }

    /// The modes to offer: the kernel's own list, or one made from the configuration when
    /// the kernel predates it.
    public var modes: [String] {
        if let listed = runtime?.modes, !listed.isEmpty { return listed }
        return summary.modes(current: runtime?.mode)
    }

    /// Selector groups in configuration order, then any the configuration did not list.
    public var groups: [String] {
        guard let runtime else { return [] }
        let known = summary.groups.filter { runtime.selectors[$0] != nil }
        return known + Set(runtime.selectors.keys).subtracting(known).sorted()
    }

    /// Every group, manual and automatic (`state.get`'s `groups`), in configuration order,
    /// then any the configuration did not list.
    public var allGroups: [String] {
        guard let runtime else { return [] }
        let all = Set(runtime.groups.keys).union(runtime.selectors.keys)
        let known = summary.groups.filter { all.contains($0) }
        return known + all.subtracting(known).sorted()
    }

    /// A group's state as the kernel reports it.
    public func group(_ tag: String) -> GroupStatus? { runtime?.groups[tag] }

    /// Whether the user chooses the group's member (a selector); an automatic group picks
    /// its own.
    public func isManual(_ group: String) -> Bool {
        runtime?.groups[group]?.manual ?? (runtime?.selectors[group] != nil)
    }

    public func members(_ group: String) -> [String] {
        runtime?.groups[group]?.members ?? runtime?.subscriptions?[group]?.map(\.name) ?? []
    }
    /// The member a group uses now: the chosen one, or an automatic group's stream member.
    public func selected(_ group: String) -> String? { runtime?.selectors[group] ?? runtime?.groups[group]?.tcp }

    /// Where most of the traffic goes: the groups on the way, and the node.
    package var mainRoute: [String] {
        Array(sequence(first: summary.exit(in: runtime?.mode)) { $0.flatMap(self.selected) }.prefix(8).compactMap { $0 })
    }

    /// The group a tap on `tag` chooses it in, on every page that is not a group's own: the first
    /// on the main route that has it and lets the user choose, or else the first of all that does.
    package func choice(of tag: String) -> String? {
        let own = allGroups.filter { !summary.subscriptions.contains($0) }
        return (mainRoute + own).first { isManual($0) && members($0).contains(tag) }
    }

    /// The node a tag leads to now, following nested groups.
    package func node(of tag: String) -> String {
        var t = tag
        for _ in 0..<8 {
            guard let next = selected(t) else { break }
            t = next
        }
        return t
    }

    /// The latency of what a group currently leads to, following nested groups.
    public func latency(_ tag: String) -> LatencyResult? {
        var t = tag
        for _ in 0..<8 {
            if let r = measured(t) { return r }
            guard let next = selected(t) else { return nil }
            t = next
        }
        return nil
    }

    /// The tag's own last result; a group's is not its selection's.
    public func measured(_ tag: String) -> LatencyResult? { cell(tag).result }

    /// Whether the tag is being tested.
    public func isTesting(_ tag: String) -> Bool { cell(tag).testing }

    private func waiting(_ tag: String) -> Bool { rounds.contains { $0.waiting.contains(tag) } }

    /// The tag's own last result, read without observing it: for orders by latency, which
    /// observe ``latencyRound`` instead.
    public func sortingLatency(_ tag: String) -> LatencyResult? { results[tag] }

    /// `tags` searched and put in order for a list of nodes. By latency the order observes
    /// ``latencyRound`` alone: it changes once a round of testing ends, and results
    /// arriving meanwhile redraw only their own nodes.
    public func arrange(_ tags: [String], search: String, order: NodeMarks.Order) -> [String] {
        if order == .latency { _ = latencyRound }
        return NodeMarks.arrange(tags, search: search, order: order, latency: sortingLatency)
    }

    private func cell(_ tag: String) -> LatencyCell {
        if let c = cells[tag] { return c }
        let c = LatencyCell(result: results[tag], testing: waiting(tag))
        cells[tag] = c
        return c
    }

    /// The outbounds testing `outbounds` measures, as the kernel expands them: groups stand
    /// for their members, nested ones too; empty is every group's.
    func testTargets(_ outbounds: [String]) -> [String] {
        var found: [String] = []
        var seen = Set<String>()
        func visit(_ tag: String, _ depth: Int) {
            let members = members(tag)
            if members.isEmpty || depth > 8 {
                if seen.insert(tag).inserted { found.append(tag) }
            } else {
                for m in members { visit(m, depth + 1) }
            }
        }
        for t in outbounds.isEmpty ? groups : outbounds { visit(t, 0) }
        return found
    }

    /// Keeps a result from a test: `ends` it, clearing the tag's testing. A result read
    /// with the state may predate one that arrived meanwhile, and does not replace it.
    private func record(_ r: LatencyResult, ends: Bool) {
        let tag = r.outbound
        if results[tag] != r && (ends || (results[tag]?.testedAtMs ?? 0) <= r.testedAtMs) {
            results[tag] = r
            cells[tag]?.result = r
            roundChanged = true
        }
        // One result answers the oldest test waiting for it; the kernel runs a test asked
        // for twice at once only once.
        if ends, let i = rounds.firstIndex(where: { $0.waiting.contains(tag) }) {
            rounds[i].waiting.remove(tag)
            if !waiting(tag) { cells[tag]?.testing = false }
        }
    }

    /// Writes the results that arrived since the last write.
    func flushLatency() {
        flushTask?.cancel()
        flushTask = nil
        let batch = pendingResults
        pendingResults = []
        for r in batch { record(r, ends: true) }
        endRoundIfIdle()
    }

    private func endRoundIfIdle() {
        guard rounds.allSatisfy(\.waiting.isEmpty), roundChanged else { return }
        roundChanged = false
        latencyRound += 1
    }

    /// The RPC also returns probes the kernel discarded after a path or node change.
    /// Only published results and state.get describe the current runtime.
    private func finishTest(_ id: Int) {
        guard rounds.contains(where: { $0.id == id }) else { return }
        flushLatency()
        if let i = rounds.firstIndex(where: { $0.id == id }) {
            for t in rounds.remove(at: i).waiting where !waiting(t) { cells[t]?.testing = false }
        }
        endRoundIfIdle()
    }

    /// Drops the cells of outbounds neither the configuration nor the runtime state has
    /// any more, as after a node source's update.
    private func pruneCells() {
        guard let runtime else { return }
        let members = Set(runtime.groups.values.flatMap(\.members))
        cells = cells.filter { tag, _ in
            summary.types[tag] != nil || runtime.selectors[tag] != nil || runtime.groups[tag] != nil || members.contains(tag)
                || results[tag] != nil || waiting(tag)
        }
    }

    /// The kernel's latency results: newer ones replace what is kept, outbounds it no
    /// longer has lose theirs.
    private func merge(_ latency: [String: LatencyResult]) {
        for r in latency.values { record(r, ends: false) }
        for tag in results.keys where latency[tag] == nil {
            results[tag] = nil
            cells[tag]?.result = nil
            roundChanged = true
        }
        endRoundIfIdle()
    }

    public var overlayCount: UInt64 { info?.overlays?.count ?? 0 }
    /// When the kernel started; nil for kernels too old to say.
    public var startedAtMs: UInt64? { info.flatMap { $0.startedAtMs > 0 ? $0.startedAtMs : nil } }
    /// Since when it has carried traffic: since it was last started here, though the kernel runs
    /// on while it is stopped; nil while it is.
    public var activeSinceMs: UInt64? { standby ? nil : info?.activeSinceMs ?? startedAtMs }

    // MARK: - Actions

    /// Menus and home suggestions can outlive the selection they described.
    public func selectFromInsight(_ group: String, from node: String, to member: String) {
        guard let g = runtime?.groups[group], g.kind == .selector, g.manual, g.tcp == node,
            selected(group) == node, g.members.contains(member) else { return }
        select(group, member)
    }

    public func select(_ group: String, _ member: String, policy: ConnectionPolicy? = nil) {
        // An automatic group picks its own member.
        guard profile == nil, isManual(group), selected(group) != member else { return }
        // The next start goes on with it when no kernel runs.
        perform(L("切换节点失败")) {
            _ = try await self.call(
                Methods.selectorSelect, Selection(connectionPolicy: policy, group: group, member: member))
        }
        // The selector_changed event confirms it; show it at once.
        chose(group, member)
    }

    /// A group's state names its member twice.
    private func chose(_ group: String, _ member: String) {
        if runtime?.selectors[group] != member { runtime?.selectors[group] = member }
        if let state = runtime?.groups[group], state.tcp != member { runtime?.groups[group]?.tcp = member }
    }

    /// Everything direct for ten minutes while the network's captive portal holds; the
    /// kernel ends it early once the portal does.
    public func captiveBypass() {
        perform(L("临时直连失败")) { [connection] in
            _ = try await connection.call(Methods.captiveBypass, Empty())
        }
    }

    public func setMode(_ mode: String) {
        guard runtime?.mode != mode else { return }
        runtime?.mode = mode
        perform(L("切换模式失败")) { [connection] in
            _ = try await connection.call(Methods.modeSet, Mode(mode: mode))
        } then: { store in
            // There is no event for a changed mode; read it back.
            await store.loadState()
        }
    }

    /// Tests a group's members, or the given outbounds; every selector's members when empty.
    public func test(_ outbounds: [String]) {
        let tags = testTargets(outbounds)
        lastRound += 1
        let id = lastRound
        rounds.append((id, Set(tags)))
        for t in tags { cells[t]?.testing = true }
        perform(L("测速失败")) { [connection, weak self] in
            _ = try await connection.call(Methods.outboundsTest, LatencyTest(outbounds: outbounds))
            await self?.finishTest(id)
        } then: { store in
            // Selections the results changed arrive as events; the state catches any missed.
            await store.loadState()
        } failed: { store in
            store.finishTest(id)
        }
    }

    /// Removes every temporary change.
    public func revertOverlays() {
        perform(L("撤销临时修改失败")) { [connection] in
            let overlays = try await connection.call(Methods.overlayList)
            for o in overlays.reversed() {
                _ = try await connection.call(Methods.overlayRemove, RemoveOverlay(actor: Self.actor, id: o.id))
            }
        } then: { store in
            await store.loadInfo()
        }
    }

    /// The temporary changes in effect, by id.
    package func standingOverlays() async -> Set<UInt64> {
        guard status.isOpen else { return [] }
        return Set(((try? await connection.call(Methods.overlayList)) ?? []).map(\.id))
    }

    public func removeOverlay(_ id: UInt64) {
        perform(L("撤销临时修改失败")) { [connection] in
            _ = try await connection.call(Methods.overlayRemove, RemoveOverlay(actor: Self.actor, id: id))
        } then: { store in
            await store.loadInfo()
        }
    }

    // MARK: - Capture

    /// The switch's state, nil when there is none to show: the kernel does not report
    /// capture, is on standby (it captures nothing, as when it is not running), or the
    /// platform's VPN service controls it.
    public var captureLook: CaptureLook? {
        guard status.isOpen, let capture, !capture.platformControlled, !capture.standby else { return nil }
        return CaptureLook(capture, external: captureExternal)
    }

    // MARK: - Device settings

    public enum Listener: Sendable { case proxy, panel }
    public var portDraft: [Listener: String] = [:]

    private struct ListenerEdit {
        var port: Int?
        var enabled: Bool?
        var listen: String?
    }

    @ObservationIgnored private var pendingListeners: [Listener: ListenerEdit] = [:]

    /// A switch consumes the field's draft before its disappearance can send a second write.
    /// Only queue the edited fields, as the generation and other settings can change meanwhile.
    public func finishPort(_ listener: Listener, enabled: Bool? = nil, listen: String? = nil) {
        var edit = pendingListeners[listener] ?? ListenerEdit()
        if let text = portDraft.removeValue(forKey: listener),
           let port = Int(text.trimmingCharacters(in: .whitespaces)), (1...65535).contains(port) {
            edit.port = port
        }
        if let enabled { edit.enabled = enabled }
        if let listen { edit.listen = listen }
        guard edit.port != nil || edit.enabled != nil || edit.listen != nil else { return }
        pendingListeners[listener] = edit
        flushListeners()
    }

    private func flushListeners() {
        guard !deviceBusy, let settings = device?.settings else { return }
        while let (listener, edit) = pendingListeners.popFirst() {
            let port = listener == .proxy ? DeviceShape.proxyPort(settings) : DeviceShape.panel(settings)?.port
            if edit.enabled == nil && (port == nil || (edit.listen == nil && port == edit.port)) { continue }
            switch listener {
            case .proxy:
                setDevice(DeviceShape.proxy(enabled: edit.enabled, port: edit.port, in: settings))
            case .panel:
                setDevice(DeviceShape.panel(enabled: edit.enabled, listen: edit.listen, port: edit.port, in: settings))
            }
            return
        }
    }

    /// Replaces device settings by item (`device.set`) against the generation they were
    /// read at. When they changed elsewhere meanwhile, they are read again and nothing is
    /// applied.
    public func setDevice(_ changes: [String: JSONValue]) {
        guard let base = device?.generation, !changes.isEmpty else { return }
        #if os(macOS)
        if changes["capture"] != nil { service?.firstRun.cancelPending() }
        #endif
        deviceBusy = true
        deviceError = nil
        Task { await writeDevice(changes, base: base) }
    }

    private func writeDevice(_ changes: [String: JSONValue], base: UInt64) async {
        defer {
            deviceBusy = false
            flushListeners()
        }
        do {
            _ = try await call(Methods.deviceSet, DeviceUpdate(baseGeneration: base, changes: .object(changes)))
        } catch let e as RpcError where e.code == ErrorCode.generationConflict {
            deviceError = L("设置在别处改过了，已重新读取")
        } catch {
            deviceError = Self.message(error)
        }
        await loadConfig()
        if changes["capture"] != nil { await loadCapture() }
    }

    /// Turns the system proxy on or off (`capture.set`), leaving TUN as it is. It points
    /// at the inbound it last used, or the first one there is; with none, the local proxy
    /// is turned on with it, in one `device.set`.
    public func setSystemProxy(_ on: Bool) {
        setCapture(systemProxy: on, tun: nil)
    }

    /// Apply both choices together during setup. The toolbar only changes one.
    public func setCapture(systemProxy: Bool, tun: Bool?) {
        sendCapture(CaptureUpdate(systemProxy: systemProxy, tun: tun))
    }

    /// The inbound the system proxy points at; nil once the local proxy was turned on with it,
    /// there being none. The write has the generation of the read, so an inbound added meanwhile
    /// is not replaced: it is read again when something changed, as a subscription does whose
    /// first download arrives.
    private func systemProxyInbound(tun: Bool?) async throws -> String? {
        for again in (0...5).reversed() {
            // The toolbar is usable before the full configuration summary arrives.
            let current = try await connection.call(Methods.deviceGet)
            let known = DeviceShape.proxyInbounds(current.settings)
            if let inbound = proxyInbound.flatMap({ known.contains($0) ? $0 : nil }) ?? known.first { return inbound }
            let useTun: Bool
            if let tun { useTun = tun } else { useTun = try await connection.call(Methods.captureGet).desired.tun }
            var changes = DeviceShape.proxy(enabled: true, in: current.settings)
            changes["capture"] = .object([
                "system_proxy": .bool(true), "tun": .bool(useTun),
                "inbound": .string(DeviceShape.proxyName(current.settings)),
            ])
            do {
                _ = try await call(Methods.deviceSet, DeviceUpdate(baseGeneration: current.generation, changes: .object(changes)))
                break
            } catch let e as RpcError where e.code == ErrorCode.generationConflict && again > 0 {}
        }
        return nil
    }

    /// Points the system proxy at another inbound, turning it on.
    public func setSystemProxyInbound(_ tag: String) {
        sendCapture(CaptureUpdate(inbound: tag, systemProxy: true))
    }

    /// Turns TUN capture on or off (`capture.set`), leaving the system proxy as it is.
    public func setTun(_ on: Bool) {
        sendCapture(CaptureUpdate(tun: on))
    }

    /// Asks for the desired capture again, after the system was changed under it.
    public func restoreCapture() {
        guard let d = capture?.desired else { return }
        sendCapture(CaptureUpdate(inbound: d.systemProxy ? d.inbound : nil, systemProxy: d.systemProxy, tun: d.tun))
    }

    private func sendCapture(_ request: CaptureUpdate) {
        #if os(macOS)
        service?.firstRun.cancelPending()
        #endif
        captureBusy = true
        actionError = nil
        Task {
            defer { captureBusy = false }
            do {
                var update = request
                if request.systemProxy == true && request.inbound == nil {
                    guard let inbound = try await systemProxyInbound(tun: request.tun) else {
                        await loadConfig()
                        return await loadCapture()
                    }
                    update.inbound = inbound
                }
                let s = try await connection.call(Methods.captureSet, update)
                setCaptureStatus(s, external: false)
            } catch {
                actionError = L("切换接管失败：%@", Self.message(error))
                await loadCapture()
            }
        }
    }

    private func setCaptureStatus(_ s: CaptureStatus, external: Bool) {
        capture = s
        captureExternal = external
        #if os(macOS)
        service?.standbyReported(s.standby)
        #endif
        if s.desired.systemProxy, let tag = s.desired.inbound { proxyInbound = tag }
    }

    func loadCapture() async {
        if let s = try? await connection.call(Methods.captureGet) {
            setCaptureStatus(s, external: captureExternal && !CaptureLook(s).matches)
        } else {
            capture = nil
        }
    }

    // MARK: - Paired devices

    func loadLinks() async {
        linksRead += 1
        let request = linksRead
        let status = try? await connection.call(Methods.linkStatus)
        // An event that came meanwhile is newer than the answer.
        guard request == linksRead else { return }
        if links != status { links = status }
    }

    /// Stops letting a paired device look at this one (`link.disallow`), from what tells that it does.
    public func disallow(_ id: String) {
        perform(L("关闭失败")) { [connection] in _ = try await connection.call(Methods.linkDisallow, LinkTarget(device: id)) } then: { await $0.loadLinks() }
    }

    // MARK: - A followed configuration

    /// Whether the configuration in use follows another device's: its rules, groups and DNS
    /// are that device's, and nodes, endpoints and subscriptions can be added to it here.
    public var followed: Bool { followedFile != nil }

    /// Whether the node, endpoint or subscription in effect as `name` can be changed here. One added
    /// here whose name the other device took is not what is in effect.
    public func editable(_ name: String) -> Bool {
        guard followed else { return true }
        return added.contains(name) && follow?.leftOut?.contains { $0.name == name && $0.cause == .nameTaken } != true
    }

    func loadFollow() async {
        // Null when it follows none; an error from a kernel without the method too.
        let status = (try? await call(Methods.followStatus, Empty())) ?? nil
        if follow != status { follow = status }
    }

    /// Asks the followed device for a newer version now (`follow.update`).
    public func updateFollow() {
        following(L("检查失败")) { store in
            // The other device may have to be dialled first.
            store.follow = try await store.connection.call(Methods.followUpdate, Empty(), timeout: .seconds(40))
        }
    }

    /// Makes the configuration `name` an ordinary one of this device (`follow.stop`).
    public func stopFollowing(_ name: String) {
        following(L("停止跟随失败")) { store in
            _ = try await store.connection.call(Methods.followStop, ProfileName(name: name))
            await store.loadFollow()
            await store.loadConfig()
            await store.window?.config?.load()
        }
    }

    private func following(_ failure: String, _ body: @escaping @MainActor (KernelStore) async throws -> Void) {
        guard !followBusy else { return }
        followBusy = true
        followError = nil
        Task {
            defer { followBusy = false }
            do { try await body(self) } catch {
                followError = Obstacle(error, doing: failure)
                await loadFollow()
            }
        }
    }

    // MARK: - Managed configuration

    /// Whether the routing sections come from a provider (`managed` in the file).
    public var isManaged: Bool { managed != nil }

    /// Checks the provider now (`managed.update`).
    public func updateManaged() {
        guard managed != nil, !managedBusy else { return }
        managedBusy = true
        actionError = nil
        Task {
            do {
                managed = try await calls.call(Methods.managedUpdate)
            } catch {
                actionError = L("更新失败：%@", Self.message(error))
                await loadManaged()
            }
            if !runs { await loadConfig() }
            managedBusy = false
            await changedStopped()
        }
    }

    /// Makes the configuration the user's own with nothing else changed, once confirmed; at once
    /// when it is already.
    public func requestTakeover(then: @escaping @MainActor () async -> Void = {}) {
        if managed == nil {
            Task { await then() }
        } else {
            Task {
                let fixed = await fixedNodes(after: "[]")
                guard managed != nil else { return await then() }
                takeoverRequest = TakeoverRequest(fixedNodes: fixed, doing: L("改成自定义"), then: then)
            }
        }
    }

    /// A change to a provider's configuration, made as it becomes the user's own: `ops` are to
    /// what the provider gave (``ChangeBase``) in generation `base`. Asks first; refused, nothing
    /// has changed and `failed` has the reason, for the editor that keeps the draft. `doing` is the
    /// change as the user asked for it, `source` the node source that goes with it, `policy` what
    /// becomes of the connections it changes the way of, `overlays` the temporary changes it makes lasting.
    func requestTakeover(
        with ops: [JSONValue], base: UInt64, doing: String, removing source: String? = nil, policy: ConnectionPolicy? = nil, replacing overlays: [UInt64] = [],
        failed: @escaping @MainActor (String) -> Void, then: @escaping @MainActor () async -> Void
    ) {
        let patch = RuleChange.json(ops)
        Task {
            let fixed = await fixedNodes(after: patch)
            guard managed != nil else { return failed(L("配置已更新，请重新打开再改。")) }
            takeoverRequest = TakeoverRequest(fixedNodes: fixed, doing: doing, source: source, patch: patch, base: base, policy: policy, overlays: overlays, failed: failed, then: then)
        }
    }

    private func fixedNodes(after patch: String) async -> UInt64 {
        let plan = try? await calls.call(Methods.configPlan, PlanRequest(variant: .patch(patch), target: .takeover))
        return plan?.takeover?.fixedNodes ?? 0
    }

    /// Takes the managed configuration over (`config.takeover`): the provider's sections
    /// are written into the file and no longer follow it; then the waiting change runs.
    public func confirmTakeover() {
        guard let request = takeoverRequest else { return }
        takeoverRequest = nil
        managedBusy = true
        actionError = nil
        Task {
            do {
                _ = try await calls.call(
                    Methods.configTakeover,
                    Takeover(actor: Self.actor, baseGeneration: request.base ?? generation, connectionPolicy: request.policy, patch: request.patch,
                        replacesOverlays: request.overlays.isEmpty ? nil : request.overlays))
                await loadManaged()
                await loadConfig()
                managedBusy = false
                await changedStopped()
                await request.then()
            } catch {
                managedBusy = false
                if let failed = request.failed { failed(Self.message(error)) } else { actionError = L("修改失败：%@", Self.message(error)) }
            }
        }
    }

    /// Follows the provider whole again and drops what was changed since
    /// ``confirmTakeover()`` (`config.hand_back`).
    public func handBack() {
        guard managed == nil, !managedBusy else { return }
        managedBusy = true
        actionError = nil
        Task {
            do {
                _ = try await calls.call(Methods.configHandBack, HandBack(actor: Self.actor, baseGeneration: generation))
                await loadManaged()
                await loadConfig()
            } catch {
                actionError = L("修改失败：%@", Self.message(error))
            }
            managedBusy = false
            await changedStopped()
        }
    }

    /// The pages read again what changed while no kernel runs to tell them.
    private func changedStopped() async {
        guard !status.isOpen else { return }
        await (live ?? self).loadStopped()
    }

    func loadManaged() async {
        // Null when there is no provider; an error from a kernel without the method too.
        let status = try? await calls.call(Methods.managedStatus)
        managed = status ?? nil
    }

    public func tailscaleLogin(_ endpoint: String) {
        perform(L("Tailscale 登录失败")) { [connection] in
            _ = try await connection.call(Methods.tailscaleLogin, TailscaleLogin(name: endpoint))
        }
    }

    // MARK: - Taildrop

    /// Sends files to a device of the tailnet. The app opens each file and passes it to the
    /// kernel; `taildrop_sending` events report the progress.
    public func sendFiles(_ urls: [URL], to peer: TailscalePeer, endpoint: String) {
        actionError = nil
        for url in urls {
            let name = url.lastPathComponent
            let id = "app-" + UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(16)
            // A file picked on iOS (or shared in) is readable only inside this scope, which
            // ends once the file is open and handed over.
            let scoped = url.startAccessingSecurityScopedResource()
            let regular = (try? url.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) ?? false
            guard regular else {
                if scoped { url.stopAccessingSecurityScopedResource() }
                actionError = L("发送 %@ 失败：只能发送文件，不能发送文件夹", name)
                continue
            }
            let size = (try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize).map(UInt64.init) ?? 0
            track(TaildropSending(filename: name, id: id, name: endpoint, sent: 0, size: size, state: .sending, target: peer.name))
            Task {
                defer { if scoped { url.stopAccessingSecurityScopedResource() } }
                do {
                    let handle = try FileHandle(forReadingFrom: url)
                    defer { try? handle.close() }
                    let params = TaildropSend(filename: name, id: id, name: endpoint, target: peer.id)
                    _ = try await connection.call(
                        Methods.tailscaleFileSend, params, passing: handle.fileDescriptor, timeout: .seconds(30))
                } catch {
                    let message = Self.message(error)
                    self.transfers[id]?.state = .failed
                    self.transfers[id]?.error = message
                    self.actionError = L("发送 %@ 失败：%@", name, message)
                }
            }
        }
    }

    /// Cancels an outgoing transfer.
    public func cancelTransfer(_ t: TaildropSending) {
        perform(L("取消发送失败")) { [connection] in
            _ = try await connection.call(Methods.tailscaleFileCancel, TaildropCancel(id: t.id, name: t.name))
        }
    }

    /// The latest transfer to `peer`.
    public func transfer(to peer: TailscalePeer, endpoint: String) -> TaildropSending? {
        transferOrder.reversed().lazy.compactMap { self.transfers[$0] }.first { $0.name == endpoint && $0.target == peer.name }
    }

    private func track(_ t: TaildropSending) {
        if transfers[t.id] == nil {
            transferOrder.append(t.id)
            if transferOrder.count > 50 { transfers[transferOrder.removeFirst()] = nil }
        }
        transfers[t.id] = t
    }

    /// The folder for received files changed: try the ones that failed again.
    public func taildropFolderChanged() {
        unsaved = []
        collectFiles()
    }

    /// Saves the files waiting in the kernel's inbox into the folder, one at a time.
    func collectFiles() {
        guard status.isOpen, taildropFolder?() != nil else { return }
        if collecting != nil {
            collectAgain = true
            return
        }
        collecting = Task {
            repeat {
                collectAgain = false
                guard let folder = taildropFolder?(),
                    let files = try? await connection.call(Methods.tailscaleFileList, TaildropQuery())
                else { break }
                for f in files where !unsaved.contains(f.filename) {
                    await save(f, into: folder)
                }
            } while collectAgain
            collecting = nil
        }
    }

    /// Takes the files that wait in the kernel now; returns once they are saved.
    public func filesCollected() async {
        collectFiles()
        while let task = collecting { await task.value }
    }

    private func save(_ f: TaildropFile, into folder: URL) async {
        do {
            let (handle, temporary) = try Taildrop.reserve(in: folder, for: f.filename)
            do {
                _ = try await connection.call(
                    Methods.tailscaleFileTake, TaildropTake(filename: f.filename, name: f.name), passing: handle.fileDescriptor,
                    timeout: .seconds(600))
                try? handle.close()
            } catch {
                try? handle.close()
                unlink(temporary.path)
                // Another client (the command line) took it first.
                if (error as? RpcError)?.code == ErrorCode.notFound { return }
                throw error
            }
            let url = try Taildrop.place(temporary, in: folder, as: f.filename)
            let from = senders.removeValue(forKey: f.filename)
            if let i = received.lastIndex(where: { $0.filename == f.filename && $0.url == nil }) { received[i].url = url }
            addRecent(.quiet, L("收到文件 %@%@", url.lastPathComponent, from.map { L("（来自 %@）", $0) } ?? ""), actor: nil)
            onAlert?(.taildropReceived(name: url.lastPathComponent, from: from, url: url))
        } catch {
            unsaved.insert(f.filename)
            actionError = L("保存收到的文件 %@ 失败：%@", f.filename, Self.message(error))
        }
    }

    /// A failed call in words: the kernel's reason code when it gave one.
    /// Adds `config` as the new configuration `name` and switches to it: what importing a
    /// file does on every platform (the iOS app does the same in the files while the VPN
    /// is off, through the kernel library).
    public func importProfile(_ name: String, config: String) async throws {
        _ = try await calls.call(Methods.profileCreate, NewProfile(config: config, from: nil, name: name))
        _ = try await calls.call(Methods.profileSwitch, ProfileSelection(actor: Self.actor, name: name))
        await loadStopped()
    }

    /// The configuration in use, by its name.
    public func currentProfile() async -> String? {
        (try? await calls.call(Methods.profileList, Empty()))?.first(where: \.current)?.name
    }

    /// The configurations there are, by name.
    public func profileNames() async throws -> [String] {
        try await calls.call(Methods.profileList, Empty()).map(\.name)
    }

    /// Deletes a configuration that is not in use.
    public func deleteProfile(_ name: String) async throws {
        _ = try await calls.call(Methods.profileDelete, ProfileName(name: name))
        await loadStopped()
    }

    public static func message(_ error: any Error) -> String {
        if let e = error as? RpcError { return e.reasonText }
        return error.localizedDescription
    }

    private func perform(
        _ failure: String, _ body: @escaping @Sendable () async throws -> Void,
        then: (@MainActor (KernelStore) async -> Void)? = nil,
        failed: (@MainActor (KernelStore) -> Void)? = nil
    ) {
        actionError = nil
        Task {
            do {
                try await body()
                await then?(self)
            } catch {
                failed?(self)
                self.actionError = L("%@：%@", failure, Self.message(error))
                if self.runs { await self.loadState() } else { await self.loadConfig() }
            }
        }
    }

    // MARK: - Signals

    func handle(_ signal: KernelSignal) {
        switch signal {
        case .status(let s):
            let wasOpen = status.isOpen
            ownStatus = s
            if !heard { heard = true }
            if s.isOpen {
                everOpened = true
                stoppedOnPurpose = false
                disconnectAlert?.cancel()
                disconnectAlert = nil
                if !wasOpen { onAlert?(.reconnected) }
            } else if wasOpen, case .retrying(let reason) = s, !disconnectExcused {
                // A kernel restart is not worth a notification; an outage is.
                disconnectAlert = Task { [weak self, disconnectGrace] in
                    try? await Task.sleep(for: disconnectGrace)
                    guard let self, !Task.isCancelled, !self.status.isOpen, !self.disconnectExcused else { return }
                    self.onAlert?(.disconnected(reason: reason))
                }
            }
            if !s.isOpen {
                if wasOpen {
                    window?.disconnected()
                    window?.connections?.disconnected()
                    tailscale = []
                }
                infoRead += 1
                secondsRead += 1
                configRead += 1
                flowGeneration = nil
                flowStateReady = false
                isRead = false
                stateRead += 1
                pendingResults = []
                let tags = rounds.flatMap(\.waiting)
                rounds = []
                for t in tags { cells[t]?.testing = false }
                endRoundIfIdle()
            }
        case .opened:
            Task { await refreshAll() }
        case .update(.lost):
            Task { await refreshAll() }
        // Of other devices.
        case .update(.there), .update(.away): break
        case .update(.event(let notice)):
            apply(notice)
        }
    }

    private static func turnsWays(_ payload: Notice.Payload) -> Bool {
        switch payload {
        case .selectorChanged, .groupSwitched, .modeChanged, .networkChanged, .configApplied, .ruleSetUpdated, .subscriptionUpdated,
             .overlayAdded, .overlayRemoved, .overlayExpired, .overlayInvalidated: true
        default: false
        }
    }

    func apply(_ notice: Notice) {
        if let g = info?.generation, notice.generation > g, !isTraffic(notice) {
            info?.generation = notice.generation
        }
        if Self.turnsWays(notice.payload) {
            turns += 1
            Task { await window?.refreshInsight() }
        }
        switch notice.payload {
        case .trafficTotal(let point):
            // Samples still in flight after unsubscribing are dropped.
            guard trafficDemand else { break }
            seconds = Traffic.appendSecond(seconds, point)
            window?.ingest(point)
        case .traffic(let sample):
            // Only the connections page asks for it; the totals come with `traffic_total`.
            window?.connections?.traffic(sample.flows)
        case .modeChanged(let change):
            runtime?.mode = change.mode
            addRecent(.quiet, L("模式切换到%@", Labels.mode(change.mode)), actor: nil)
        case .ruleSetFailed(let failure):
            if failure.fallback != .cached || failure.code?.isDownloadRefusal != true {
                addRecent(.warning, L("规则集 %@ 更新失败：%@", failure.name, RuleSetText.failure(failure, category: failure.category)), actor: L("自动"))
            }
            window?.rules?.ruleSetFailed(tag: failure.name, kind: failure.category)
            Task { await window?.rules?.loadRuleSets() }
        case .flowOpened(let f):
            window?.connections?.opened(f)
        case .flowClosed(let end):
            window?.connections?.closed(end)
        case .flowRejected(let r):
            window?.connections?.rejected(r, generation: notice.generation)
        case .log(let entry):
            window?.logs?.received(entry)
        case .selectorChanged(let s):
            chose(s.group, s.member)
            addRecent(.quiet, L("%@ 切换到 %@", s.group, s.member), actor: nil)
        case .groupSwitched(let s):
            // An automatic group's members move on their own; the pages show the new one.
            if s.network == .udp {
                if runtime?.groups[s.group]?.udp != s.member { runtime?.groups[s.group]?.udp = s.member }
            } else if runtime?.groups[s.group]?.tcp != s.member {
                runtime?.groups[s.group]?.tcp = s.member
            }
        case .latencyTested(let r):
            guard notice.generation >= (info?.generation ?? 0) else { return }
            // A test of many outbounds reports them one by one; they are written together.
            pendingResults.append(r)
            if flushTask == nil {
                flushTask = Task { [weak self, latencyBatch] in
                    try? await Task.sleep(for: latencyBatch)
                    guard !Task.isCancelled else { return }
                    self?.flushLatency()
                }
            }
        case .configApplied(let v):
            window?.connections?.invalidateExplanation()
            stateRead += 1
            configRead += 1
            flowGeneration = nil
            flowStateReady = false
            pendingResults = []
            // Temporary changes and a switch have lines of their own.
            if !Self.toldApart.contains(v.source ?? .unknown("")) {
                addRecent(.config, TextTable.text(.event, "config_applied") + Self.sourceText(v.source), actor: actorLabel(v.actor, v.source, account: v.account))
            }
            Task {
                await loadInfo()
                await loadState()
                await loadConfig()
                await loadManaged()
                await loadFollow()
                await loadExpiries()
                await window?.configChanged()
                await window?.connections?.loadRules()
                await window?.reloadPages()
                await window?.config?.load()
            }
        case .profileChanged(let p):
            addRecent(.config, L("切换到配置「%@」", p.name), actor: nil)
            window?.said.uses(p.name)
            Task {
                await loadInfo()
                await loadFollow()
                await window?.config?.load()
                await window?.otherChanged()
            }
        case .profileListChanged:
            Task {
                await window?.config?.load()
                await window?.otherChanged()
            }
        case .overlayAdded(let o):
            addRecent(.temporary, L("临时修改：%@", o.note ?? L("第 %@ 条", o.id)), actor: actorLabel(o.actor, account: o.account))
            Task { await loadInfo() }
        case .overlayRemoved(let o):
            addRecent(.quiet, L("撤销了临时修改：%@", o.note ?? L("第 %@ 条", o.id)), actor: actorLabel(o.actor, account: o.account))
            Task { await loadInfo() }
        case .overlayExpired(let o):
            addRecent(.quiet, L("临时修改到期：%@", o.note ?? L("第 %@ 条", o.id)), actor: L("自动"))
            Task { await loadInfo() }
        case .overlayInvalidated(let inv):
            addRecent(.warning, L("临时修改失效：%@", inv.reasonText), actor: L("自动"))
            Task { await loadInfo() }
        case .ruleSetUpdated(let tag):
            addRecent(.quiet, TextTable.text(.event, "rule_set_updated", ["tag": tag]), actor: L("自动"))
            Task { await window?.rules?.loadRuleSets() }
        case .tailscaleStatus(let update):
            let i = tailscale.firstIndex { $0.name == update.name }
            let s = TailscaleMerge.apply(update, to: i.map { tailscale[$0] })
            if let i { tailscale[i] = s } else { tailscale.append(s) }
            if (s.taildrop?.waiting ?? 0) > 0 { collectFiles() }
        case .taildropReceived(let r):
            senders[r.filename] = r.from
            received.append(ReceivedFile(filename: r.filename, from: r.from, endpoint: r.name, size: r.size, atMs: UInt64(Date().timeIntervalSince1970 * 1000)))
            if received.count > 50 { received.removeFirst() }
            collectFiles()
        case .taildropSending(let t):
            track(t)
        case .captureChanged(let change):
            let stopped = standby
            setCaptureStatus(change.status, external: change.external)
            // Stopped or started, here or by another client: since when it runs is new.
            if standby != stopped { Task { await loadInfo() } }
        case .managedFailed(let failure):
            if managed?.updatedAtMs == nil || failure.code?.isDownloadRefusal != true {
                addRecent(.warning, L("配置更新失败：%@", RuleSetText.failure(failure, category: failure.category)), actor: L("自动"))
            }
            Task { await loadManaged() }
        case .managedPending:
            Task { await loadManaged() }
        case .subscriptionUpdated(let change):
            addRecent(.quiet, L("节点来源 %@ 已更新", change.name), actor: L("自动"))
            sourceUpdated()
        case .networkChanged(let change):
            // An earlier daemon.info can still be in flight across a wake.
            infoRead += 1
            stateRead += 1
            pendingResults = []
            info?.network = change.network
            info?.networkResolving = false
            if let n = change.network { networks[n.id] = n }
            onNetwork?(change.network)
            Task {
                let unknown = info == nil
                if unknown { await loadInfo() }
                async let state: Void = loadState()
                if unknown { await window?.refreshInsight() }
                await state
            }
        case .networkNamed(let n):
            networkNamed(n)
        case .agentChanges(let list): setAgentChanges(list)
        case .updateChanged(let status): setUpdate(status)
        case .linkChanged(let status):
            linksRead += 1
            if links != status { links = status }
        case .linkViewed(let viewed):
            guard let i = links?.devices.firstIndex(where: { $0.id == viewed.device }) else { break }
            links?.devices[i].access?.viewedAtMs = UInt64(Date().timeIntervalSince1970 * 1000)
        case .followChanged(let status):
            if follow != status { follow = status }
        case .attentionRaised(let item):
            hold(item)
            onAlert?(.attentionRaised(item))
        case .attentionUpdated(let item):
            hold(item)
            onAlert?(.attentionUpdated(item))
        case .attentionResolved(let r):
            attention.removeAll { $0.key == r.key }
            onAlert?(.attentionResolved(r))
        case .subscriptionFailed(let failure):
            if failure.fallback != .cached || failure.code?.isDownloadRefusal != true {
                addRecent(.warning, L("节点来源 %@ 更新失败：%@", failure.name, RuleSetText.failure(failure, category: failure.category)), actor: L("自动"))
            }
            Task { await window?.nodes?.loadSubscriptions() }
        default:
            break
        }
    }

    private func isTraffic(_ n: Notice) -> Bool {
        if case .traffic = n.payload { return true }
        return false
    }

    /// Who made a change; one an account made over HTTP (`account`) came from the panel.
    public func actorLabel(_ a: String?, _ source: HistorySource? = nil, account: String? = nil) -> String? {
        if let account, !account.isEmpty { return L("面板") }
        if let a {
            if a == NSUserName() { return L("你") }
            if a == "expiry" { return L("自动") }
            // What the command line says when nobody gave a name.
            if a.hasPrefix("rollback to ") { return L("命令行") }
            if let who = LogEvent.who(a) { return who }
        }
        switch source {
        case .startup?, .startupChanged?: return L("启动")
        case .overlayExpired?: return L("自动")
        default: return nil
        }
    }

    /// What applied a configuration and has an event of its own, which says more.
    nonisolated static let toldApart: Set<HistorySource> = [.overlayAdded, .overlayRemoved, .overlayExpired, .profileSwitch]

    static func sourceText(_ source: HistorySource?) -> String {
        switch source {
        case .startup?: L("（启动）")
        case .startupChanged?: L("（启动时配置变了）")
        case .apply?: L("（重新读取配置文件）")
        case .write?: L("（修改并写入配置文件）")
        case .rollback?: L("（回滚）")
        case .managedUpdate?: L("（订阅更新）")
        case .takeover?: L("（改成自定义）")
        case .followUpdate?: L("（跟随更新）")
        case .conversion?: L("（转换旧格式）")
        case .device?: L("（本机设置）")
        default: ""
        }
    }

    private func addRecent(_ tone: RecentItem.Tone, _ text: String, actor: String?) {
        recentID += 1
        recent.insert(
            RecentItem(id: recentID, tone: tone, text: text, actor: actor, timeMs: UInt64(Date().timeIntervalSince1970 * 1000)),
            at: 0)
        if recent.count > Self.recentLimit { recent.removeLast(recent.count - Self.recentLimit) }
    }

    // MARK: - Networks

    func loadNetworks() async {
        // Kernels before `network.list` name only the current network.
        guard let list = try? await connection.call(Methods.networkList) else { return }
        var all: [String: NetworkIdentity] = [:]
        for n in list { all[n.id] = n }
        if let n = info?.network { all[n.id] = n }
        networks = all
    }

    private func networkNamed(_ n: NetworkIdentity) {
        networks[n.id] = n
        if info?.network?.id == n.id {
            infoRead += 1
            info?.network = n
        }
    }

    /// The name people see for the network with identifier `id`, when the kernel knows it.
    public func networkName(_ id: String) -> String? {
        (info?.network?.id == id ? info?.network : networks[id]).map(NetworkNames.label)
    }

    /// The network with identifier `id`, as the kernel gives it.
    public func network(_ id: String) -> NetworkIdentity? {
        info?.network?.id == id ? info?.network : networks[id]
    }

    /// Names a network, or drops its name (nil or empty).
    public func renameNetwork(_ id: String, _ name: String?) {
        let trimmed = name?.trimmingCharacters(in: .whitespacesAndNewlines)
        let naming = NetworkNaming(name: trimmed?.isEmpty == false ? trimmed : nil, network: id)
        actionError = nil
        Task {
            do {
                // The event names it too; the answer covers a connection without events.
                networkNamed(try await connection.call(Methods.networkSetName, naming))
            } catch {
                actionError = L("改名失败：%@", Self.message(error))
            }
        }
    }

    /// The kernel cannot tell now whether a rule's condition on `field` holds: it knows no
    /// network, or the system withholds the Wi-Fi name.
    public func undecided(_ field: String) -> Bool {
        guard field == "network_type" || field == "wifi_ssid",
            status.isOpen, let info, info.networkResolving != true
        else { return false }
        guard let network = info.network else { return true }
        return field == "wifi_ssid" && network.kind == .wifi && network.wifiName == nil
    }

    /// Reports the Wi-Fi name the app read for the current network; nil when it cannot.
    public func reportWifiName(_ id: String, _ name: String?) async {
        let report = WifiNameReport(network: id, wifiName: name)
        if let n = try? await connection.call(Methods.networkReportWifiName, report) { networkNamed(n) }
    }

    // MARK: - Loading

    /// A call about the configuration or this device's settings: to the kernel, or to what
    /// answers for it while it does not run.
    func call<P: Encodable & Sendable, R: Decodable & Sendable>(
        _ method: RPCMethod<P, R>, _ params: P, timeout: Duration? = nil
    ) async throws -> R {
        if !status.isOpen, let stopped { return try await stopped.call(method, params) }
        guard let timeout else { return try await connection.call(method, params) }
        return try await connection.call(method, params, timeout: timeout)
    }

    /// No kernel runs, and something else answers about the configurations.
    var answersStopped: Bool { !status.isOpen && (live ?? self).stopped != nil }

    /// ``call(_:_:timeout:)`` where a connection is asked for: the calls about configurations,
    /// which are answered while no kernel runs too.
    var calls: any KernelConnection { live == nil ? ConfigurationCalls(self) : connection }

    /// The whole of `config.get`, however long.
    func configView() async throws -> ConfigView {
        guard !status.isOpen, let stopped else { return try await connection.call(Methods.configGet) }
        return try await stopped.configView()
    }

    /// Reads the configuration the next start uses, while the kernel does not run.
    public func loadStopped() async {
        guard await readStopped() else { return }
        await window?.config?.load()
        await window?.reloadPages()
    }

    /// Downloads the sources nothing was heard from yet, for a configuration that does not run: a
    /// running kernel asks for them itself.
    func askAdded() async {
        guard !runs, let sources = try? await calls.call(Methods.subscriptionList) else { return }
        for source in sources where source.type == .remote && source.checkedMs == nil {
            _ = try? await calls.call(Methods.subscriptionUpdate, SubscriptionUpdate(name: source.name), timeout: .seconds(60))
        }
        await loadStopped()
        await loadConfig()
    }

    /// The store's part of ``loadStopped()``. No event tells of a change then, so whatever
    /// makes one reads again.
    @discardableResult
    func readStopped() async -> Bool {
        guard !status.isOpen, stopped?.isStopped == true else { return false }
        await loadConfig()
        await loadFollow()
        await loadManaged()
        return true
    }

    func refreshAll() async {
        // A window attached during this refresh loads its own snapshot. A
        // second read could overwrite traffic it has already started receiving.
        let attached = window
        // First, so the catalog is read again when the kernel was replaced.
        await loadInfo()
        // The configuration reads the catalog first when it has none for this build.
        async let b: Void = loadState()
        async let c: Void = loadConfig()
        async let d: Void = loadTailscale()
        async let e: Void = loadAttention()
        async let f: Void = loadCapture()
        async let g: Void = loadManaged()
        async let h: Void = loadNetworks()
        async let i: Void = loadAgentChanges()
        async let j: Void = loadLinks()
        async let k: Void = loadFollow()
        async let l: Void = loadExpiries()
        async let m: Void = loadUpdate()
        _ = await (b, c, d, e, f, g, h, i, j, k, l, m)
        isRead = status.isOpen
        #if os(macOS)
        service?.firstRun.applyPending(self)
        #endif
        if trafficDemand { await loadSeconds() }
        if status.isOpen { window?.stateRead() }
        if let attached, attached === window { await attached.reload() }
    }

    /// The app can be suspended while the tunnel and control socket stay up.
    /// Reconcile the current network even when there was no reconnect or gap notice.
    func reconcileNetwork() async {
        let previous = info?.network?.id
        await loadInfo()
        if previous != info?.network?.id {
            pendingResults = []
            await loadState()
        }
    }

    /// Reads on until the kernel an upgrade replaced has finished its connections.
    public func followPrevious(every pause: Duration = .seconds(5)) async {
        while info?.previous != nil {
            do { try await Task.sleep(for: pause) } catch { return }
            await loadInfo()
        }
    }

    func loadInfo() async {
        infoRead += 1
        let request = infoRead
        let v: DaemonInfo
        do {
            v = try await connection.call(Methods.daemonInfo)
        } catch {
            // A kernel older than the app may answer in a shape this app no longer reads. Its
            // build alone still lets the app offer to update it.
            guard request == infoRead, let old = try? await connection.call(Self.kernelBuildOnly), request == infoRead else { return }
            olderKernelBuild = old.build.isEmpty ? old.version : old.build
            #if os(macOS)
            service?.kernelReported(build: old.build)
            #endif
            return
        }
        guard request == infoRead else { return }
        olderKernelBuild = nil
        let networkChanged = info?.network?.id != v.network?.id
        // A different build after a reconnect means the kernel was replaced.
        if let old = info, old.build != v.build || old.version != v.version {
            addRecent(.config, L("版本换成了 %@", v.build.isEmpty ? v.version : v.build), actor: nil)
        }
        info = v
        if let n = v.network { networks[n.id] = n }
        if networkChanged { onNetwork?(v.network) }
        #if os(macOS)
        service?.kernelReported(build: v.build)
        service?.standbyReported(capture?.standby ?? v.standby)
        #endif
    }

    /// The kernel is about to stop on purpose; its going away is not an outage.
    public func expectStop() {
        stoppedOnPurpose = true
        disconnectAlert?.cancel()
        disconnectAlert = nil
    }

    /// The kernel may go away for a while and come back: an upgrade hands over to the new
    /// one. Losing it meanwhile is no outage.
    public func expectReconnect(within: Duration = .seconds(60)) {
        reconnectExpected = Date().addingTimeInterval(Double(within.components.seconds))
        disconnectAlert?.cancel()
        disconnectAlert = nil
    }

    /// The Mac goes to sleep, or woke up: losing the kernel then is no outage.
    public func systemSleeping(_ asleep: Bool) {
        sleeping = asleep
        if asleep {
            disconnectAlert?.cancel()
            disconnectAlert = nil
        } else {
            expectReconnect(within: .seconds(30))
        }
    }

    /// Losing the kernel now would not be an outage: stopped on purpose, on standby, handing
    /// over, or around sleep.
    var disconnectExcused: Bool {
        stoppedOnPurpose || standby || sleeping || Date() < reconnectExpected
    }

    /// The kernel's build, or its version when the build is unknown.
    public var kernelBuild: String? {
        guard let info else { return olderKernelBuild }
        return info.build.isEmpty ? info.version : info.build
    }

    /// The build of a kernel whose `daemon.info` this app cannot read in full.
    public private(set) var olderKernelBuild: String?

    /// The two `daemon.info` fields every kernel has answered with.
    struct KernelBuild: Decodable, Sendable {
        var build = ""
        var version = ""
        init(build: String, version: String = "") {
            self.build = build
            self.version = version
        }
        init(from decoder: any Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            build = try c.decodeIfPresent(String.self, forKey: .build) ?? ""
            version = try c.decodeIfPresent(String.self, forKey: .version) ?? ""
        }
        enum CodingKeys: String, CodingKey { case build, version }
    }

    static let kernelBuildOnly = RPCMethod<Empty, KernelBuild>(name: Methods.daemonInfo.name, level: .readOnly)

    func loadState() async {
        stateRead += 1
        let read = stateRead
        guard var v = try? await connection.call(Methods.stateGet), read == stateRead else { return }
        let latency = v.latency
        v.latency = [:]
        adopt(v.expanded())
        flowStateReady = true
        merge(latency)
        pruneCells()
    }

    /// A source's nodes are members of the groups that take of it. Several sources updating
    /// together are read once.
    private func sourceUpdated() {
        guard sourcesTask == nil else { return }
        sourcesTask = Task { [weak self, sourceBatch] in
            try? await Task.sleep(for: sourceBatch)
            guard let self else { return }
            sourcesTask = nil
            async let state: Void = loadState()
            async let expiries: Void = loadExpiries()
            await window?.nodes?.loadSubscriptions()
            _ = await (state, expiries)
        }
    }

    private func adopt(_ v: RuntimeState) {
        // The same state again redraws nothing.
        if runtime != v {
            var owners: [String: String] = [:], protocols: [String: String] = [:], insecure: Set<String> = []
            for (source, nodes) in v.subscriptions ?? [:] {
                for node in nodes {
                    owners[node.name] = source
                    protocols[node.name] = node.protocol
                    if node.insecure == true { insecure.insert(node.name) }
                }
            }
            if owners != subscriptionOwner { subscriptionOwner = owners }
            if protocols != subscriptionProtocols { subscriptionProtocols = protocols }
            if insecure != subscriptionInsecure { subscriptionInsecure = insecure }
            cachedInventory = nil
            runtime = v
        }
    }

    func loadConfig() async {
        if let live { return await loadConfiguration(of: live) }
        configRead += 1
        let request = configRead
        // Only the summary is kept; the configuration can be large.
        if catalog.isEmpty || catalogBuild != kernelBuild { await loadCatalog(reloadConfig: false) }
        if let d = try? await call(Methods.deviceGet, Empty()), request == configRead { device = d }
        if let v = try? await configView(), request == configRead {
            if status.isOpen { flowGeneration = v.generation }
            configurationGeneration = v.generation
            let previousEndpoints = endpoints
            adopt(v)
            // What there is to know of one that does not run is in it.
            if !runs {
                let kept = try? await call(Methods.stateGet, Empty())
                guard request == configRead, !runs else { return }
                adopt(RuntimeState(of: v.config, subscriptions: v.subscriptions, kept: kept))
            }
            if !previousEndpoints.isEmpty && endpoints != previousEndpoints { window?.reconcileEndpoints() }
            pruneCells()
        }
    }

    private func adopt(_ v: ConfigView) {
        cachedInventory = nil
        summary = ConfigSummary(config: v.config, device: device?.settings ?? .null, catalog: catalog)
        configPath = v.file.fromFile ? v.file.path : nil
        let own = FollowedFile.follows(v.file.config) ? v.file.config : nil
        added = own.map(FollowedFile.added) ?? []
        if followedFile != own { followedFile = own }
        if !configurationRead { configurationRead = true }
    }

    /// Reads the configuration schema once per kernel build.
    func loadCatalog(reloadConfig: Bool) async {
        let build = kernelBuild
        guard catalog.isEmpty || catalogBuild != build else { return }
        guard let schema = try? await call(Methods.configSchema, Empty()) else { return }
        catalog = Catalog(schema: schema)
        catalogBuild = build
        if reloadConfig { await loadConfig() }
    }

    func loadTailscale(collectWaiting: Bool = true) async {
        tailscaleRead &+= 1
        let read = tailscaleRead
        guard let v = try? await connection.call(Methods.tailscaleStatus, TailscaleQuery()),
              !Task.isCancelled, read == tailscaleRead else { return }
        if tailscale != v { tailscale = v }
        // Files that arrived while the app was not running.
        if collectWaiting, v.contains(where: { ($0.taildrop?.waiting ?? 0) > 0 }) { collectFiles() }
    }

    func loadSeconds() async {
        guard trafficDemand else { return }
        secondsRead += 1
        let request = secondsRead
        let before = seconds.last?.timeMs
        guard let history = try? await connection.call(Methods.trafficHistory, TrafficQuery(resolution: .second)),
              request == secondsRead, trafficDemand else { return }
        // Preserve live samples received during the read, without duplicating
        // any seconds that the snapshot already contains.
        let cutoff = max(before ?? 0, history.points.last?.timeMs ?? 0)
        let newer = seconds.drop { $0.timeMs <= cutoff }
        seconds = Array((history.points.suffix(60) + newer).suffix(60))
    }

    /// When the subscriptions end, for the system to remind of it at the time. On the phone the
    /// network extension does this as the VPN stops.
    public func loadExpiries() async {
        #if os(macOS)
        guard let onAlert, let list = try? await connection.call(Methods.subscriptionList) else { return }
        let followed = (try? await connection.call(Methods.managedStatus)) ?? nil
        // Of one name, the later is the one the kernel tells of.
        var expiries = [followed].compactMap { $0 }.compactMap { m in
            m.name.flatMap { SubscriptionReminders.Expiry(name: $0, expire: m.userinfo?.expire, aheadMs: m.expiringMs, managed: true) }
        }
        expiries += list.compactMap { SubscriptionReminders.Expiry(name: $0.name, expire: $0.userinfo?.expire, aheadMs: $0.expiringMs) }
        onAlert(.subscriptionExpiries(expiries))
        expiriesTask?.cancel()
        // One renewed since, with the same nodes, is not told of: asked again before the next is due.
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        guard let wait = SubscriptionReminders.untilNext(expiries, now: now) else { return }
        expiriesTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(wait))
            if !Task.isCancelled { await self?.loadExpiries() }
        }
        #endif
    }

    /// The kernel's attention items; then the notifications are made to agree with them. A
    /// kernel without the method has none.
    func loadAttention() async {
        do {
            let items = try await connection.call(Methods.attentionList)
            if attention != items { attention = items }
            onAlert?(.attentionListed(items))
        } catch {
            attention = []
        }
    }

    /// A kernel without the method lists none.
    func loadAgentChanges() async {
        setAgentChanges((try? await connection.call(Methods.agentChanges)) ?? [])
    }

    private func setAgentChanges(_ list: [AgentChange]) {
        if agentChanges != list { agentChanges = list }
        onAlert?(.agentChanges(list.map {
            AgentNotice(AgentChangeText.notice($0), sinceMs: $0.sinceMs, atMs: $0.atMs, target: .openAgentChange($0.id))
        }))
    }

    func loadUpdate() async {
        setUpdate(try? await connection.call(Methods.updateStatus))
    }

    private func setUpdate(_ status: AppUpdate?) {
        let look = status.flatMap { UpdateLook($0, app: appVersion) }
        if update != look { update = look }
        if updatesDaily != (status?.daily ?? false) { updatesDaily = status?.daily ?? false }
        switch look {
        case .ready(let release)?: if updateReady != release { updateReady = release }
        case .checking?: break
        default: if updateReady != nil { updateReady = nil }
        }
        if status != nil, look != .checking, updateNotice != .some(updateReady?.version) {
            updateNotice = .some(updateReady?.version)
            if let version = updateReady?.version {
                if updateTold != version { onAlert?(.updateReady(version: version)) }
            } else {
                onAlert?(.updateGone)
            }
        }
        if updateReady != nil { window?.updateCame() }
        switch look {
        case .checking?, .unknown?: break
        case .found?:
            if fetchesUpdate { fetchUpdate() }
        default: fetchesUpdate = false
        }
    }

    /// Looks for a newer version, and downloads it.
    public func checkUpdate() {
        fetchesUpdate = true
        askUpdate(Methods.updateCheck)
    }

    public func fetchUpdate() {
        fetchesUpdate = false
        askUpdate(Methods.updateDownload)
    }

    public func cancelUpdate() { askUpdate(Methods.updateCancel) }

    private func askUpdate(_ method: RPCMethod<Empty, AppUpdate>) {
        Task {
            do { setUpdate(try await connection.call(method)) } catch { await loadUpdate() }
        }
    }

    /// Whether the kernel checks by itself.
    public func setUpdatesDaily(_ on: Bool) {
        updatesDaily = on
        Task {
            do { setUpdate(try await connection.call(Methods.updateSet, UpdateSettings(daily: on))) } catch { await loadUpdate() }
        }
    }

    /// The arrival of the version that is here was told in the window; from now on it waits in the
    /// toolbar, and a notification sent before the window was in front has nothing to add.
    package func toldUpdate() {
        guard let version = updateReady?.version, updateTold != version else { return }
        updateTold = version
        updateMemory?.set(version, forKey: Self.toldKey)
        onAlert?(.updateGone)
    }

    /// Puts back what an agent changed, the configuration file included. When that would take
    /// someone else's later change along, nothing changes and `conflict` shows it instead.
    public func undoAgent(_ id: UInt64, conflict: @escaping @MainActor () -> Void) {
        guard undoing == nil else { return }
        undoing = id
        actionError = nil
        Task {
            defer { undoing = nil }
            do {
                _ = try await connection.call(Methods.agentUndo, AgentChangeId(id: id))
            } catch let e as RpcError where e.code == ErrorCode.fileChanged || e.code == ErrorCode.generationConflict {
                actionError = L("没有撤销：之后又有别的改动")
                conflict()
            } catch let e as RpcError where e.code == ErrorCode.notFound {
                // Undone elsewhere, or too long ago: the list says what there is.
                await loadAgentChanges()
            } catch {
                actionError = L("撤销失败：%@", Self.message(error))
            }
        }
    }

    private func hold(_ item: AttentionItem) {
        attention.removeAll { $0.key == item.key }
        attention.append(item)
        attention.sort(by: Self.listed)
    }

    /// The kernel's order: highest level first, then the latest first.
    static func listed(_ a: AttentionItem, _ b: AttentionItem) -> Bool {
        let (x, y) = (rank(a.level), rank(b.level))
        return x != y ? x > y : a.sinceMs > b.sinceMs
    }

    private static func rank(_ l: AttentionLevel) -> Int {
        switch l {
        case .connectivity: 4
        case .needsAction: 3
        case .headsUp: 2
        case .notice, .diagnosis: 1
        case .unknown: 0
        }
    }
}

/// A change waiting for the managed configuration to be taken over.
public struct TakeoverRequest: Identifiable {
    public let id = UUID()
    /// How many nodes nothing updates any more afterwards.
    let fixedNodes: UInt64
    /// What the user is doing: `停用规则「ads」`.
    let doing: String
    var source: String?
    var patch: String?
    var base: UInt64?
    var policy: ConnectionPolicy?
    var overlays: [UInt64] = []
    var failed: (@MainActor (String) -> Void)?
    let then: @MainActor () async -> Void

    public var title: String { L("%@？", doing) }

    public var consequence: String {
        if let source { return TextTable.text(.message, "customize_source_gone", ["name": source]) }
        return fixedNodes == 0 ? TextTable.text(.message, "customize_nodes_update")
            : TextTable.text(.message, "customize_nodes_fixed", ["count": "\(fixedNodes)"])
    }
}
