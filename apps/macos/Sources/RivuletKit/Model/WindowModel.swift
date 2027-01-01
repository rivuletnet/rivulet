import Darwin
import Foundation
import Observation
import RivuletControl

public enum Page: String, CaseIterable, Identifiable, Sendable {
    /// `insight` took in 连接 and, on the Mac, 诊断: they lead to it there.
    /// `tailscale` and `wireguard` show one endpoint each, the one `WindowModel` names.
    case overview, nodes, connections, insight, rules, diagnose, config, logs, tailscale, wireguard, settings
    #if os(iOS)
    /// The paired devices, a page under 更多. The Mac has them in its settings.
    case devices
    #endif

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .overview: L("首页")
        case .nodes: TextTable.text(.objectKind, "node")
        case .connections: L("连接")
        case .rules: TextTable.text(.word, "mode.rule")
        case .diagnose: L("诊断")
        case .config: L("配置")
        case .logs: L("日志")
        case .tailscale: "Tailscale"
        case .wireguard: "WireGuard"
        case .settings: L("设置")
        case .insight: L("洞察")
        #if os(iOS)
        case .devices: L("已配对设备")
        #endif
        }
    }

    public var glyph: Glyph {
        switch self {
        case .overview: AppObject.home.glyph
        case .nodes: AppObject.node.glyph
        case .connections, .insight: AppObject.insight.glyph
        case .rules: AppObject.rule.glyph
        case .diagnose: "stethoscope"
        case .config: AppObject.config.glyph
        case .logs: AppObject.log.glyph
        case .tailscale: AppObject.tailscale.glyph
        case .wireguard: AppObject.wireguard.glyph
        case .settings: AppObject.settings.glyph
        #if os(iOS)
        case .devices: AppObject.device.glyph
        #endif
        }
    }

}

/// The two pages of 洞察: 连接 is about who, 发现 about when.
public enum InsightMode: String, CaseIterable, Sendable {
    case links, discoveries

    public var title: String {
        switch self {
        case .links: L("连接")
        case .discoveries: L("发现")
        }
    }
}

/// The data only the main window shows: traffic history and memory. Created when the
/// window opens. Only an unsaved draft keeps the detached model alive.
@MainActor @Observable
public final class WindowModel {
    public var page: Page {
        get { displayedPage }
        set {
            #if os(macOS)
            // A window request must not tear down the current editor, or change
            // sidebar selection even briefly. Deep links use this same entry.
            if let presentInsight, newValue == .insight || newValue == .connections || newValue == .diagnose {
                if newValue == .connections { insightMode = .links }
                presentInsight()
                if newValue == .diagnose { examining = true }
                return
            }
            #endif
            visit(newValue)
        }
    }

    /// The configuration open in the pages in place of the one in use; it does not run.
    public private(set) var other: KernelStore?
    /// Leaving a draft in ``other`` waits for the user.
    public var confirmLeaving = false
    @ObservationIgnored private var leaving: (() -> Void)?
    private let use = ProfileUse()
    /// ``other`` is being put to use.
    public var switching: Bool { use.pending != nil }
    /// The one that was in ``other`` and just was put to use, for a moment.
    public var switched: String? { use.done }

    /// An edit in ``other`` that is not saved.
    public var otherDraft: Bool {
        other != nil && (rules?.unsaved == true || nodes?.inspectorDirty == true)
    }
    /// The details of a rule ask for themselves what becomes of the changes in them.
    private var asksToLeave: Bool { rules?.setEditor?.changed == true || rules?.noting?.changed == true || rules?.notingBusy == true || rules?.editing?.inPlace == true && (rules?.dirty == true || rules?.saving == true) }
    private var otherBusy: Bool {
        other != nil && (rules?.committing == true || nodes?.inspectorBusy == true || other?.managedBusy == true || switching)
    }

    /// Shows a page, of the configuration in use or of `profile`. Whatever leads to a page
    /// comes through here, so the pages are never left on another configuration.
    func visit(_ page: Page, of profile: String? = nil, then: @escaping @MainActor (WindowModel) -> Void = { _ in }) {
        guard !otherBusy else { return }
        if let rules, asksToLeave {
            return rules.leave { [weak self] rules in
                rules.close()
                self?.visit(page, of: profile, then: then)
            }
        }
        guard !otherDraft else {
            leaving = { [weak self] in self?.visit(page, of: profile, then: then) }
            confirmLeaving = true
            return
        }
        let was = displayedPage
        let swapped = other != nil || profile != nil
        if swapped {
            dropPages()
            other = profile.map { KernelStore(profile: $0, of: store) }
        }
        displayedPage = page
        if swapped && displayedPage == was { pageChanged() }
        opened(displayedPage)
        then(self)
    }

    /// Asks about every edit that is not saved, on its page, and goes on once there is none.
    public func settleDrafts(then next: @escaping @MainActor () -> Void) {
        guard !otherBusy else { return }
        let again: @MainActor (WindowModel) -> Void = { $0.settleDrafts(then: next) }
        if let rules, rules.unsaved || asksToLeave {
            rules.leave { [weak self] rules in
                rules.close()
                self.map(again)
            }
        } else if retainedRules?.unsaved == true {
            visit(.rules, then: again)
        } else if retainedNodes?.inspectorDirty == true {
            visit(.nodes, then: again)
        } else if config == nil, retainedEditor?.keepDraft == true {
            visit(.config, then: again)
        } else if nodes?.inspectorDirty == true || config?.keepDraft == true {
            leaving = { [weak self] in self.map(again) }
            confirmLeaving = true
        } else {
            next()
        }
    }

    /// Told of every page opened, the one that is ``page`` already too: the phone may show the
    /// list it is opened from.
    @ObservationIgnored public var opened: @MainActor (Page) -> Void = { _ in }

    /// Gives up the draft in ``other`` and goes on to what waited for it.
    public func discardAndLeave() {
        let next = leaving
        leaving = nil
        confirmLeaving = false
        rules?.editing = nil
        nodes?.discardDraft()
        if config?.dirty == true { config?.revertDraft() }
        next?()
    }

    /// Back to ``other`` on the configuration page.
    public func finishOther() {
        guard let other, let name = other.profile else { return }
        let ended = other.ended
        visit(.config) { window in
            guard let config = window.config else { return }
            if let ended { config.report(ended) } else if config.viewing == name { Task { await config.load() } } else { config.view(name) }
        }
    }

    /// Puts ``other`` to use; its page then shows it as the one in use.
    public func useOther() {
        guard let open = other, let name = open.profile, open.ended == nil, !otherBusy else { return }
        if let rules, asksToLeave {
            return rules.leave { [weak self] rules in
                rules.close()
                self?.useOther()
            }
        }
        guard !otherDraft else {
            leaving = { [weak self] in self?.useOther() }
            confirmLeaving = true
            return
        }
        use.begin(name)
        open.actionError = nil
        Task {
            var failure: String?
            do {
                _ = try await store.calls.call(Methods.profileSwitch, ProfileSelection(actor: KernelStore.actor, name: name))
            } catch {
                failure = L("切换失败：%@", KernelStore.message(error))
            }
            await use.seen()
            use.end(failure == nil)
            if let failure { open.actionError = failure }
            if failure == nil, other === open {
                open.end(TextTable.text(.message, "profile_other_used", ["name": name]))
                visit(stacked ? .config : page)
            } else {
                await otherChanged()
            }
        }
    }

    /// The configurations changed: ``other`` may have another content, another name or none,
    /// or be the one in use. A draft in it stays to be seen, and can only be given up.
    func otherChanged() async {
        // It is looked at once that is done.
        guard !switching, let open = other, let name = open.profile,
              let list = try? await store.calls.call(Methods.profileList, Empty()), other === open else { return }
        let current = list.first { $0.name == name }?.current
        if current == false {
            open.end(nil)
            await rules?.reload()
            await nodes?.reload()
            return
        }
        let reason = TextTable.text(.message, current == true ? "profile_other_used" : "profile_other_gone", ["name": name])
        open.end(reason)
        guard !otherDraft else { return }
        if current == true { visit(stacked ? .config : page) } else { visit(.config) { $0.config?.report(reason) } }
    }

    /// The window goes, and what was open beside the configuration in use with it.
    public func forgetOther() {
        guard other != nil else { return }
        dropPages()
        other = nil
        displayedPage = .config
    }

    /// The pages as the phone's app went to the background, for when it comes back.
    private var suspendedRules: RulesModel?
    private var suspendedNodes: NodesModel?

    /// The pages of one configuration go before those of another come.
    private func dropPages() {
        suspendedRules = nil
        suspendedNodes = nil
        if let rules { keep(rules) }
        if let nodes { keep(nodes) }
        rules = nil
        nodes = nil
    }

    /// The rules of the configuration in use are there at once on the way back, and read anew
    /// then. A draft and a phone's page are found as they were left; the rest begins afresh.
    private func keep(_ m: RulesModel) {
        if other == nil { retainedRules = m }
        m.detach()
        if !stacked, !m.holds { (m.tab, m.search) = (.rules, ""); m.dismiss() }
    }

    private func keep(_ m: NodesModel) {
        if other == nil { retainedNodes = stacked || m.inspectorDirty || m.inspectorBusy ? m : nil }
        m.detach()
    }

    private var displayedPage: Page = .overview {
        didSet {
            if page == .connections {
                displayedPage = .insight
                quietly { insightMode = .links }
                pageChanged()
                return
            }
            // The phone keeps 诊断 on its 更多 tab.
            if page == .diagnose && !stacked {
                displayedPage = .insight
                if page != oldValue { pageChanged() }
                examining = true
                return
            }
            if page != oldValue { pageChanged() }
        }
    }
    #if os(macOS)
    /// Pairing with a computer that shows a code, or choosing a configuration of one to follow.
    public var joining: JoinModel?
    #endif
    /// The toolbar's notices spread as a list, and the last hour's events opened from there.
    package var noticesOpen = false
    package var activityOpen = false
    /// Those still floating, which the toolbar does not count yet.
    package var noticesInFlight: Set<String> = []
    /// The toolbar's notices, as a view of the system's.
    @ObservationIgnored package weak var noticePill: AnyObject?
    @ObservationIgnored package var noticesOnScreen = false
    /// Whether someone is looking at the app; the app says.
    @ObservationIgnored public var inUse: @MainActor () -> Bool = { true }
    /// A notice that comes now is told in the window, so the system need not.
    public var showsNotices: Bool { noticesOnScreen && inUse() }

    /// The sidebar opens the connection list. Other entry points can recall the last view.
    public var insightMode: InsightMode = WindowModel.lastInsightMode {
        didSet {
            guard insightMode != oldValue else { return }
            cameFromDiscovery = false
            if oldValue == .links {
                linkScope = flowGroups?.scope
                links.leaveEvidence()
            }
            trail = []
            UserDefaults.standard.set(insightMode.rawValue, forKey: Self.insightModeKey)
            if !quiet { pageChanged() }
            if insightMode == .links { flowGroups?.scope = linkScope ?? .current }
        }
    }
    static let insightModeKey = "insight.mode"
    static var lastInsightMode: InsightMode {
        UserDefaults.standard.string(forKey: insightModeKey).flatMap(InsightMode.init(rawValue:)) ?? .links
    }
    @ObservationIgnored private var quiet = false
    private func quietly(_ change: () -> Void) {
        quiet = true
        change()
        quiet = false
    }

    package var links = LinkInvestigation()
    /// 发现: the traffic over time and the problems in it.
    @ObservationIgnored package private(set) lazy var discovery = DiscoveryReport(store: store)
    /// The day of what 连接 has chosen.
    @ObservationIgnored package private(set) lazy var subjects = SubjectReport(store: store)
    /// 连接 was reached through something chosen in 发现, which it leads back to.
    package var cameFromDiscovery = false
    package var insightShows: Bool { insightVisible }
    /// The test of one destination, over the insight page.
    package var examining = false
    /// The pages open over 连接 or 发现, where one shows at a time.
    package var trail: [InsightStep] = [] { didSet { if trail != oldValue { trailChanged(from: oldValue) } } }
    /// The stack those pages are in. One changed while it does not show is built anew: SwiftUI
    /// leaves a page put on a hidden stack blank.
    package private(set) var trailStack = 0
    /// Those of their lists that have conditions of their own.
    private var boards: [ObjectIdentifier: LinkBoard] = [:]
    @ObservationIgnored var noticeRead: Task<Void, Never>?
    /// 连接's own network, kept while 发现 or another page shows. The live subscription and
    /// tick samples detach as usual, and closing the window drops it.
    @ObservationIgnored private var linkScope: FlowGroupsModel.Scope?
    #if os(macOS)
    @ObservationIgnored package var presentInsight: (() -> Void)?
    package var insightDetached = false {
        didSet { if oldValue != insightDetached { pageChanged() } }
    }
    #endif
    /// The phone's pages open over each other. The Mac's sit side by side in one window.
    #if os(macOS)
    @ObservationIgnored package var stacked = false
    #else
    @ObservationIgnored package let stacked = true
    #endif
    private var insightVisible: Bool {
        #if os(macOS)
        if insightDetached { return true }
        #endif
        return page == .insight
    }
    public var showsConnections: Bool {
        insightVisible && (insightMode == .links || trail.contains(where: \.live))
    }

    /// The connections and logs pages' data, only while that page is shown.
    public private(set) var connections: ConnectionsModel?
    /// The connections half's groups, alongside `connections`.
    public private(set) var flowGroups: FlowGroupsModel?
    /// Names an app by its bundle identifier; the views say how.
    @ObservationIgnored package var appName: @MainActor (String) -> String? = { _ in nil } { didSet { flowGroups?.appName = appName } }
    /// The list made of them, alongside `connections`.
    package private(set) var board: LinkBoard?
    /// Whether the insight window can be seen; the app says.
    @ObservationIgnored package var insightSeen = true { didSet { board?.seen = insightSeen } }
    /// Whether any of its windows can be seen; the app says. Behind other apps' windows the
    /// traffic is kept but neither drawn nor are the reports read: it is all made up for at once
    /// when a window can be seen again.
    package var seen = true {
        didSet {
            guard seen, seen != oldValue else { return }
            if let behind { (minutes, quarters) = behind }
            behind = nil
            tick &+= 1
            samplesSinceStats = 0
            Task { await refreshStats() }
        }
    }
    /// The traffic as it went on out of sight.
    @ObservationIgnored private var behind: (minutes: [TrafficPoint], quarters: [TrafficPoint])?
    public private(set) var logs: LogsModel?
    /// The phone's lists as they were left, which show again at once.
    private struct Lists {
        var connections: ConnectionsModel?
        var groups: FlowGroupsModel?
        var board: LinkBoard?
        var boards: [ObjectIdentifier: LinkBoard] = [:]
    }
    private var left = Lists()
    private var leftLogs: LogsModel?
    /// A deep link (e.g. from a missing kernel) only targets this visit.
    public private(set) var settingsPane: SettingsPane?

    public func openSettings(_ pane: SettingsPane? = nil) {
        settingsPane = pane
        page = .settings
    }

    public private(set) var rules: RulesModel?
    public private(set) var nodes: NodesModel?
    public private(set) var config: ConfigModel?
    private var retainedNodes: NodesModel?
    private var retainedRules: RulesModel?
    private var retainedEditor: ConfigModel?
    #if os(iOS)
    /// ``config``, or as it was left while another tab shows: the pages over the list stay.
    public var keptConfig: ConfigModel? { config ?? retainedEditor }
    /// Likewise, of the configuration in use.
    public var keptRules: RulesModel? { other == nil ? rules ?? suspendedRules ?? retainedRules : nil }
    public var keptNodes: NodesModel? { other == nil ? nodes ?? suspendedNodes ?? retainedNodes : nil }
    public var keptLogs: LogsModel? { logs ?? leftLogs }
    #endif
    /// ``board``, or as a phone's page left it.
    package var keptBoard: LinkBoard? { board ?? left.board }
    public var hasDraft: Bool {
        (config ?? retainedEditor)?.keepDraft == true || retainedRules?.unsaved == true || retainedNodes?.inspectorDirty == true
    }

    private func detachEditor() {
        guard let config else { return }
        config.detach()
        // The phone's page comes back as it was, then reads again.
        retainedEditor = stacked || config.keepDraft ? config : nil
        self.config = nil
    }
    /// Kept while the window is open, so the last result stays.
    @ObservationIgnored public private(set) lazy var diagnose = DiagnoseModel(store: store)
    /// The Tailscale page's search, filter and open device, kept while the window is open.
    @ObservationIgnored public private(set) lazy var tailscalePage = TailscaleModel(store: store)
    /// Setting up Tailscale, and whether its page is open.
    @ObservationIgnored public private(set) lazy var tailscaleSetup = TailscaleSetup(store: store, page: tailscalePage)
    public var settingUpTailscale = false
    /// The WireGuard page's endpoint and open peer, kept while the window is open.
    @ObservationIgnored public private(set) lazy var wireguardPage = WireGuardModel(store: store)
    /// A new endpoint's form while it is open.
    public var adding: EndpointEditor?
    /// Giving configurations away and taking them; the app says how.
    @ObservationIgnored public var sharing = Sharing()
    /// The import sheet's data while it is open.
    public var importer: ImportModel?
    /// The running kernel's history, shared by the home page and the clock.
    package private(set) var activityHistory: [HistoryEntry] = []
    @ObservationIgnored private var historyRequest = 0
    public var lastChange: HistoryEntry? { activityHistory.last }
    /// The traffic chart's range. The last one chosen is kept in the app's defaults, so
    /// the chart opens on it.
    public var range: TrafficRange = WindowModel.lastRange {
        didSet {
            guard range != oldValue else { return }
            UserDefaults.standard.set(range.rawValue, forKey: Self.rangeKey)
        }
    }
    static let rangeKey = "traffic.range"
    static var lastRange: TrafficRange {
        UserDefaults.standard.string(forKey: rangeKey).flatMap(TrafficRange.init(rawValue:)) ?? .minute
    }
    public private(set) var minutes: [TrafficPoint] = []
    public private(set) var quarters: [TrafficPoint] = []
    public private(set) var stats: Stats?
    /// What was read of the home page since the kernel answered.
    private(set) var homeParts: HomeParts = [] {
        didSet { if homeRunning, home == .waiting, homeParts == .all { arrive() } }
    }
    /// Today's traffic is known, even if there was none.
    public private(set) var historyRead = false
    public private(set) var home = HomeEntrance.waiting
    /// How long the figures wait for the last of what they show.
    @ObservationIgnored var homePatience: Duration = .seconds(2)
    @ObservationIgnored private var homeRunning = false
    @ObservationIgnored private var homeWait: Task<Void, Never>?
    public private(set) var appFootprint: UInt64?
    /// Bumped once per traffic sample, so time-relative views redraw.
    public private(set) var tick = 0
    /// The kernel's insight for the home page's layers; read with the stats while the
    /// home page shows.
    /// The kernel's conclusions that hold (`conclusions.list`).
    public private(set) var conclusions: [Conclusion] = []
    public private(set) var outbounds: InsightOutbounds?
    public private(set) var services: InsightServices?
    public private(set) var findings: InsightFindings?
    private var timelineEntries: [TimelineEntry]?
    public var timeline: [TimelineEntry] { timelineEntries ?? [] }
    private var insightContext: HomeLayers.Context?
    private var failedReports: [String] = []
    public var insightUnavailable: String? {
        guard insightContext == HomeLayers.Context(store.info), !failedReports.isEmpty else { return nil }
        return failedReports.joined(separator: L("、")) + L("暂时读不到，正在重试")
    }
    @ObservationIgnored private var insightRequest = 0
    @ObservationIgnored private var initialRead: Task<Void, Never>?
    @ObservationIgnored private var pageRead: Task<Void, Never>?

    @ObservationIgnored public let store: KernelStore
    @ObservationIgnored private var samplesSinceStats = 0

    static let statsEvery = 5

    /// How what was asked for on any page went.
    public let said = Said()

    public init(store: KernelStore) {
        self.store = store
        store.onChanged = { [weak self, weak store] change, overlay in
            guard let overlay else { return self?.said.tell(change) ?? () }
            self?.said.tell(change) { store?.removeOverlay(overlay) }
        }
        store.onFailed = { [weak self] in self?.said.fail($0) }
    }

    /// Joins the store and loads the history.
    public func attach() {
        store.window = self
        if store.isRead { stateRead() }
        initialRead?.cancel()
        pageChanged(reloading: true)
        initialRead = Task { [weak self] in await self?.reload(initial: true) }
    }

    public func detach() {
        if stacked {
            (suspendedRules, suspendedNodes) = (rules ?? suspendedRules, nodes ?? suspendedNodes)
        } else {
            forgetOther()
        }
        initialRead?.cancel()
        initialRead = nil
        pageRead?.cancel()
        pageRead = nil
        insightRequest += 1
        noticeRead?.cancel()
        // A phone's app comes back to the page it was left on.
        if stacked {
            if insightMode == .links, let flowGroups { linkScope = flowGroups.scope }
            links.suspend()
        } else {
            links.endVisit()
            leaveInsight()
            linkScope = nil
        }
        leaveLists()
        leaveLogs()
        rules?.detach()
        rules = nil
        nodes?.detach()
        nodes = nil
        detachEditor()
        if store.window === self { store.window = nil }
    }

    private func leaveLists() {
        guard let m = connections else { return }
        if stacked {
            m.suspend()
            left = Lists(connections: m, groups: flowGroups, board: board, boards: boards)
        } else {
            m.detach()
        }
        (connections, flowGroups, board, boards) = (nil, nil, nil, [:])
    }

    private func leaveLogs() {
        guard let m = logs else { return }
        m.detach()
        leftLogs = stacked ? m : nil
        logs = nil
    }

    /// The list a page over another shows, or the one it has a connection of.
    package func board(of state: LinkInvestigation) -> LinkBoard? {
        state === links ? keptBoard : boards[ObjectIdentifier(state)] ?? left.boards[ObjectIdentifier(state)]
    }

    /// The pages gone back from that still show, sliding away with what they had.
    private var slidingOff: [InsightStep] = []

    private func trailChanged(from old: [InsightStep]) {
        if !insightVisible { trailStack += 1 }
        let gone = (slidingOff + old).filter { !trail.contains($0) }
        slidingOff = stacked && insightVisible ? gone : []
        if slidingOff.isEmpty { close(gone) }
        let opened = trail.last.map { !old.contains($0) } == true
        selectProblem(in: opened || slidingOff.isEmpty ? trail : slidingOff)
        pageChanged()
    }

    /// A page over the insight's is out of sight: for good if it was gone back from.
    package func disappeared(_ step: InsightStep) {
        guard slidingOff.contains(step) else { return }
        slidingOff.removeAll { $0 == step }
        close([step])
        if slidingOff.isEmpty { selectProblem(in: trail) }
        updateBoards()
    }

    private func close(_ steps: [InsightStep]) {
        for case .link(let state) in steps { state.closeInspector() }
    }

    private func selectProblem(in steps: [InsightStep]) {
        guard stacked else { return }
        discovery.select(steps.lazy.compactMap { if case .problem(let id) = $0 { id } else { nil } }.last, movingChart: false)
    }

    /// Those of the lists that are open, and only what can be seen of them kept up to date.
    private func updateBoards() {
        guard stacked, let flowGroups else { return }
        let open = (trail + slidingOff).compactMap { step -> LinkInvestigation? in
            switch step {
            case .links(let state), .link(let state): state === links ? nil : state
            default: nil
            }
        }
        boards = boards.filter { id, _ in open.contains { ObjectIdentifier($0) == id } }
        for state in open where boards[ObjectIdentifier(state)] == nil {
            boards[ObjectIdentifier(state)] = LinkBoard(flowGroups) { state }
        }
        let seen: LinkInvestigation? = switch trail.last {
        case .links(let state), .link(let state): state
        case .subject, nil: links
        default: nil
        }
        board?.seen = seen === links
        for (id, board) in boards { board.seen = seen.map(ObjectIdentifier.init) == id }
    }

    /// The model with an edit that waited for the page, unless that is another configuration's now.
    private func takeSuspended<M>(_ model: inout M?, _ shown: (M) -> KernelStore) -> M? {
        defer { model = nil }
        return model.flatMap { shown($0) === other ?? store ? $0 : nil }
    }

    private func pageChanged(reloading: Bool = false) {
        if page != .settings { settingsPane = nil }
        pageRead?.cancel()
        pageRead = nil
        if page == .overview && !reloading {
            pageRead = Task { [weak self] in
                await self?.loadLastChange()
                await self?.loadInsight()
                guard !Task.isCancelled else { return }
                await self?.readInsight()
            }
        }
        if !insightVisible {
            close(slidingOff)
            slidingOff = []
            // A phone's tab is found again as it was left.
            if stacked {
                if insightMode == .links, let flowGroups { linkScope = flowGroups.scope }
                links.suspend()
            } else {
                links.endVisit()
                linkScope = nil
                leaveInsight()
            }
        }
        if insightVisible && page != .overview && !reloading {
            pageRead = Task { [weak self] in
                await self?.loadInsight()
                guard !Task.isCancelled else { return }
                await self?.readInsight()
            }
        }
        if showsConnections {
            if connections == nil {
                let m = left.connections ?? ConnectionsModel(store: store)
                connections = m
                m.attach()
                let groups = left.groups ?? FlowGroupsModel(store: store, flows: m)
                flowGroups = groups
                if stacked {
                    let elsewhere = insightMode == .discoveries && discovery.network != store.info?.network?.id
                    groups.scope = insightMode == .links ? linkScope ?? .current : elsewhere ? .all : .current
                }
                groups.appName = appName
                groups.troubles = { [discovery] in discovery.troubles }
                board = left.board ?? LinkBoard(groups) { [unowned self] in links }
                boards = left.boards
                left = Lists()
                board?.seen = insightSeen
            }
            updateBoards()
        } else {
            leaveLists()
        }
        // The phone's page of ``other`` stays under what was opened from it.
        if page == .config || stacked && other != nil {
            if config == nil {
                config = retainedEditor ?? ConfigModel(store: store)
                config?.installed = installed
                retainedEditor = nil
                config?.attach()
            }
        } else {
            detachEditor()
        }
        if page == .nodes {
            if nodes == nil {
                let m = takeSuspended(&suspendedNodes, \.store) ?? other.map(NodesModel.init(store:)) ?? retainedNodes ?? NodesModel(store: store)
                if other == nil { retainedNodes = nil }
                nodes = m
                m.attach()
            }
        } else if let m = nodes {
            keep(m)
            nodes = nil
        }
        if page == .rules {
            if rules == nil {
                let m = takeSuspended(&suspendedRules, \.store) ?? other.map(RulesModel.init(store:)) ?? retainedRules ?? RulesModel(store: store)
                if other == nil { retainedRules = nil }
                rules = m
                m.attach()
            }
        } else if let m = rules {
            keep(m)
            rules = nil
        }
        if page == .logs {
            if logs == nil {
                let m = leftLogs ?? LogsModel(store: store)
                logs = m
                leftLogs = nil
                m.attach()
            }
        } else {
            leaveLogs()
        }
    }

    /// Has the home page's figures come in when they are read, once each time a kernel runs. The
    /// page tells of `running` only: of parts read within one frame it would miss the last.
    public func updateHome(running: Bool) {
        homeRunning = running
        guard running else {
            homeWait?.cancel()
            homeWait = nil
            if home != .waiting { home = .waiting }
            return
        }
        guard home == .waiting else { return }
        if homeParts == .all { return arrive() }
        guard homeWait == nil else { return }
        // What cannot be read must not keep the rest from being seen.
        homeWait = Task { [weak self, homePatience] in
            try? await Task.sleep(for: homePatience)
            if !Task.isCancelled { self?.arrive() }
        }
    }

    private func arrive() {
        homeWait?.cancel()
        homeWait = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(600))
            if !Task.isCancelled, self?.home == .arriving { self?.home = .there }
        }
        home = .arriving
    }

    /// The store read all of its own.
    func stateRead() { homeParts.insert(.state) }

    /// The connection is gone: what is read next is another run's.
    func disconnected() {
        historyRequest += 1
        activityHistory = []
        homeParts = []
        left.connections?.disconnected()
    }

    func reload(initial: Bool = false) async {
        guard !Task.isCancelled else { return }
        let connection = store.connection
        // Quarter hours from a day and a quarter back cover local midnight across DST.
        let since = UInt64(Date().timeIntervalSince1970 * 1000) - 26 * 3_600_000
        async let m = try? connection.call(Methods.trafficHistory, TrafficQuery(resolution: .minute))
        async let q = try? connection.call(Methods.trafficHistory, TrafficQuery(resolution: .quarterHour, sinceMs: since))
        if initial, store.status.isOpen { await store.reconcileNetwork() }
        let (mv, qv) = await (m, q)
        guard !Task.isCancelled else { return }
        behind = nil
        if let mv { minutes = mv.points }
        if let qv {
            quarters = qv.points
            historyRead = true
            homeParts.insert(.history)
        }
        await refreshStats()
        guard !Task.isCancelled else { return }
        await loadLastChange()
        // Each page already starts its own snapshot on attach. Only a
        // reconnect or a gap in the event stream needs a second snapshot.
        guard !initial, !Task.isCancelled else { return }
        await connections?.load()
        await logs?.load()
        await reloadPages()
        await config?.load()
    }

    /// The rules and nodes shown, after the configuration may have changed.
    func reloadPages() async {
        guard other == nil else { return await otherChanged() }
        await rules?.reload()
        await nodes?.reload()
    }

    /// A new configuration generation.
    func configChanged() async {
        await loadLastChange()
    }

    func loadLastChange() async {
        historyRequest += 1
        let request = historyRequest
        if let history = try? await store.connection.call(Methods.configHistory), request == historyRequest {
            activityHistory = history
        }
    }

    /// Opens the import sheet.
    public func beginImport(reader: ImportModel.Reader? = nil) {
        importer = ImportModel(store: store, reader: reader, share: sharing.backend)
    }

    /// Opens it to add nodes to the configuration the nodes page shows.
    public func beginAdding(reader: ImportModel.Reader? = nil) {
        Task { importer = await ImportModel.adding(to: other ?? store, reader: reader, share: sharing.backend) }
    }

    /// The import sheet goes. What was imported is said at the foot of the page, with the way back
    /// to the configuration it took the place of; what was added is shown on the nodes page.
    public func closeImport() {
        guard let done = importer, done.done else { return importer = nil }
        importer = nil
        if let words = done.said {
            if let before = done.replaced {
                said.tell(
                    words, about: done.created, undo: { [weak self] in self?.config?.switchProfile(before) },
                    undoing: TextTable.text(.message, "use_again", ["name": before]))
            } else {
                said.tell(words, about: done.created)
            }
        }
        guard done.into != nil else { return }
        // The phone stays on its list, which has the source now: the page of one is empty until it is downloaded.
        if !stacked, let scope = done.provided ? .provider : done.source.map(NodeScope.source) { nodes?.initialScope = scope }
        Task { await nodes?.reload() }
    }

    /// One second of traffic from the store's subscription.
    func ingest(_ second: TrafficPoint) {
        let known = behind ?? (minutes, quarters)
        let next = (minutes: Traffic.accumulate(known.minutes, second, step: Traffic.minuteMs, keep: 3_600_000),
                    quarters: Traffic.accumulate(known.quarters, second, step: Traffic.quarterMs, keep: 48 * 3_600_000))
        guard seen else { return behind = next }
        (minutes, quarters) = next
        tick &+= 1
        samplesSinceStats += 1
        // Memory has no event; it is read along with the traffic the window already gets.
        if samplesSinceStats >= Self.statsEvery {
            samplesSinceStats = 0
            Task { await refreshStats() }
        }
    }

    func refreshStats() async {
        if let s = try? await store.connection.call(Methods.statsGet) {
            stats = s
            homeParts.insert(.stats)
        }
        guard !Task.isCancelled else { return }
        appFootprint = Self.ownFootprint()
        await refreshInsight()
        if page == .rules { await rules?.loadHits() }
    }

    /// Refresh visible reports immediately on a path change, even without a traffic tick.
    func refreshInsight() async {
        guard page == .overview || insightVisible else { return }
        await loadInsight()
        guard !Task.isCancelled else { return }
        await readInsight()
    }

    /// What the insight view on screen has that is due again.
    private func readInsight() async {
        guard insightVisible else { return }
        let charted = switch trail.last {
        case nil, .movers: true
        default: false
        }
        await discovery.refresh(showing: insightMode == .discoveries && charted)
        guard showsConnections else { return }
        await connections?.refreshEndings(homeInput().services)
        await subjects.refresh()
    }

    /// What only the insight window read goes with it.
    private func leaveInsight() {
        cameFromDiscovery = false
        examining = false
        discovery.reset()
        subjects.reset()
    }

    /// The home count covers every network, including flows kept across a network change.
    public func openActiveConnections() {
        page = .connections
        guard let flowGroups else { return }
        trail = []
        links.endVisit()
        links.status = .active
        flowGroups.scope = .all
    }

    /// An insight object: what is known of it with its connections, and a network's day in 发现.
    public func openInsight(_ subject: InsightPage.Subject) { show(subject) }

    /// What a log line names: a node, a service or a network in the insight's objects, a
    /// group on the nodes page, a rule set on the rules page, a device on the Tailscale page.
    public func openLog(_ link: LogEvent.Link) {
        switch link {
        case .outbound(let tag) where store.summary.roles[tag] == .group || store.summary.groups.contains(tag):
            showNodes(tag, .group(tag))
        case .outbound(let tag):
            openInsight(.init(.node, tag))
        case .service(let name):
            openInsight(.init(.service, name))
        case .network(let id):
            openInsight(.init(.network, id))
        case .ruleSet(let tag):
            visit(.rules) {
                $0.rules?.tab = .ruleSets
                $0.rules?.ruleSetSelection = [tag]
            }
        case .peer(let name):
            tailscalePeer = name
            page = .tailscale
        }
    }

    /// A group or a source on the nodes page: beside its members on the Mac; on the phone,
    /// which shows one page at a time, the members to choose from.
    private func showNodes(_ tag: String, _ scope: NodeScope) {
        visit(.nodes) {
            guard let nodes = $0.nodes, !nodes.inspectorDirty && !nodes.inspectorBusy else { return }
            #if os(iOS)
            nodes.initialScope = scope
            #else
            nodes.selection = tag
            #endif
        }
    }

    /// What a button of the kernel's does (an attention item's, a conclusion's): acts, or
    /// opens the page it names. Returns the web page to open, which only the app can.
    @discardableResult
    public func perform(_ action: Attention.Action) -> URL? {
        switch action {
        case .restoreCapture: store.restoreCapture()
        case .updateManaged: store.updateManaged()
        case .temporaryDirect: store.captiveBypass()
        case .open(let link): openLog(link)
        case .openEndpoint(let name): open(endpoint: name)
        case .openSubscription(let tag):
            showNodes(tag, .source(tag))
        case .openProvider: visit(.config) { _ in }
        case .openPortal(let url): return URL(string: url)
        case .undoAgent(let id): store.undoAgent(id) { [weak self] in self?.openAgentChange(id) }
        case .openAgentChange(let id): openAgentChange(id)
        case .openUpdate:
            showsUpdate = store.updateReady != nil
            // The notification opened the app: the kernel has yet to say.
            updateAsked = !showsUpdate && !store.isRead
        case .stopAccess(let id): store.disallow(id)
        case .openDevice(let id):
            #if os(iOS)
            shownDevice = id
            page = .devices
            #else
            openSettings(.devices)
            #endif
        case .removeEndpoint(let name):
            removing = store.endpoints.first { $0.name == name }.map { EndpointRemoval(store: store, target: $0) }
        case .login(let name):
            if let url = store.tailscale.first(where: { $0.name == name })?.loginUrl.flatMap(URL.init(string:)) { return url }
            store.tailscaleLogin(name)
            open(endpoint: name)
        }
        return nil
    }

    /// The file this computer's service starts with.
    @ObservationIgnored public var installed: String?
    /// See ``readStartup()``.
    public private(set) var startup: String?

    /// The configuration the kernel starts on, or runs with, for a home page without figures: as the
    /// kernel tells, or its files where none can be asked. Nil when that cannot be told.
    public func readStartup() async {
        var name = store.status.isOpen ? await store.currentProfile() : nil
        if name == nil, let installed {
            name = await Task.detached { KeptProfiles.read(installed).profiles.first(where: \.current)?.name }.value
        }
        if !Task.isCancelled, startup != name { startup = name }
    }

    /// The endpoint a notice offers to remove, its removal reviewed over the page.
    public var removing: EndpointRemoval?

    /// What an agent changed, over the configuration's versions. One no longer listed leaves
    /// the versions alone.
    private func openAgentChange(_ id: UInt64) {
        visit(.config) { window in window.agentChange = window.store.agentChanges.first { $0.id == id } }
    }

    #if os(iOS)
    /// The paired device whose page is open over the list, by its identifier.
    public var shownDevice: String?
    #endif

    /// The newer version of the app, over the page: what changed in it, and putting it in place.
    public var showsUpdate = false
    @ObservationIgnored private var updateAsked = false
    func updateCame() {
        guard updateAsked else { return }
        updateAsked = false
        showsUpdate = true
    }
    #if os(macOS)
    /// Puts it in place.
    @ObservationIgnored public private(set) lazy var softwareUpdate = SoftwareUpdate(connection: store.connection)

    /// Edits are asked about on their pages, so the update leaves the screen for them.
    public func installUpdate() {
        guard let release = store.updateReady else { return }
        if hasDraft || rules?.unsaved == true || nodes?.inspectorDirty == true { showsUpdate = false }
        settleDrafts { [weak self] in
            self?.showsUpdate = true
            self?.softwareUpdate.install(release)
        }
    }
    #endif

    /// The agent's change shown in full.
    public var agentChange: AgentChange?

    /// A Tailscale device the page should choose when it next shows, by name.
    public var tailscalePeer: String?

    /// The endpoint an endpoint page shows, by name; nil on other pages.
    public var shownEndpoint: String? {
        switch page {
        case .tailscale: tailscalePage.shownName
        case .wireguard: wireguardPage.component?.name
        default: nil
        }
    }

    /// Shows the endpoint `name` on its type's page.
    public func open(endpoint name: String) {
        guard let type = store.endpoints.first(where: { $0.name == name })?.type, let p = EndpointKind.page(type) else { return }
        switch p {
        case .tailscale:
            tailscalePage.endpoint = name
        case .wireguard:
            wireguardPage.endpoint = name
        default:
            break
        }
        page = p
    }

    /// Adds an endpoint: a form opens in ``adding``, or Tailscale's short page.
    public func add(_ addition: EndpointAddition) {
        if addition == .tailscale { settingUpTailscale = true }
        else { adding = EndpointEditor(store: store, new: addition.type, ownServer: addition == .tailscaleOwnServer) }
    }

    /// A form added the endpoint `name`: a Tailscale one goes on to its login.
    public func added(_ name: String) {
        guard store.endpoints.first(where: { $0.name == name })?.type == EndpointKind.tailscale else { return }
        tailscalePage.loggingIn = name
        Task { await store.refreshTailscale() }
    }

    /// The page's title: an endpoint's name on its page.
    public var pageTitle: String { shownEndpoint ?? page.title }

    /// A local deletion or an external reload can retire a selected endpoint while
    /// its runtime status is still in flight. Leave unrelated pages alone.
    func reconcileEndpoints() {
        let endpoints = store.endpoints
        let ts = endpoints.filter { $0.type == EndpointKind.tailscale }
        let wg = endpoints.filter { $0.type == EndpointKind.wireguard }
        if let name = tailscalePage.loggingIn, !ts.contains(where: { $0.name == name }) {
            tailscalePage.loggingIn = nil
        }
        if let name = tailscalePage.shownName, !ts.contains(where: { $0.name == name }) {
            tailscalePage.editing = false
            tailscalePage.endpoint = ts.first?.name
            tailscalePeer = nil
        }
        if let name = wireguardPage.endpoint, !wg.contains(where: { $0.name == name }) {
            wireguardPage.editing = false
            wireguardPage.endpoint = wg.first?.name
        }
        if (page == .tailscale && ts.isEmpty) || (page == .wireguard && wg.isEmpty) { page = .overview }
    }

    /// The home page's layers' data: the current network's insight, the last hour's
    /// occasional events and the kernel's conclusions, in one round of calls.
    public func loadInsight() async {
        await loadInsight(reconcile: true)
    }

    private func loadInsight(reconcile: Bool) async {
        guard !Task.isCancelled else { return }
        let c = store.connection
        let hourAgo = UInt64(Date().timeIntervalSince1970 * 1000) - 3_600_000
        insightRequest += 1
        let request = insightRequest
        let context = HomeLayers.Context(store.info)
        let network = context.network
        // The live reports return the kernel's current network when unscoped.
        // Pinning them to a stale ID would yield valid, empty historical reports.
        async let o = try? c.call(Methods.insightOutbounds, InsightOutboundsQuery())
        async let s = try? c.call(Methods.insightServices, InsightServicesQuery())
        async let f = try? c.call(Methods.insightFindings, InsightFindingsQuery(network: network))
        async let t = try? c.call(Methods.insightTimeline, InsightTimelineQuery(network: network, sinceMs: hourAgo))
        async let p = try? c.call(Methods.conclusionsList, ConclusionsQuery())
        let (ov, sv, fv, tv, pv) = await (o, s, f, t, p)
        guard !Task.isCancelled, request == insightRequest else { return }
        let mismatch = (ov != nil && ov?.network != network) || (sv != nil && sv?.network != network)
        if reconcile, mismatch, context == HomeLayers.Context(store.info) {
            await store.reconcileNetwork()
            guard !Task.isCancelled, request == insightRequest else { return }
        }
        // A foreground or reconnect read may have learned of the change in
        // parallel. Only the newest request retries, and at most once.
        guard context == HomeLayers.Context(store.info) else {
            if reconcile { await loadInsight(reconcile: false) }
            return
        }
        insightContext = context
        outbounds = ov?.network == network ? ov : nil
        services = sv?.network == network ? sv : nil
        failedReports = [
            outbounds == nil ? L("节点报告") : nil, services == nil ? L("服务报告") : nil,
            fv == nil ? L("异常判断") : nil, tv == nil ? L("最近事件") : nil, pv == nil ? TextTable.text(.event, "conclusion_started") : nil,
        ].compactMap { $0 }
        if let services {
            Task {
                await SiteIcons.shared.offer(services.sites ?? []) { domain in
                    try await c.call(Methods.insightIcon, InsightIconQuery(service: domain))
                }
            }
        }
        findings = fv
        conclusions = pv ?? []
        timelineEntries = tv?.entries
        // Those read before the network is known are read again with it.
        if store.info != nil { homeParts.insert(.reports) }
    }

    /// The toolbar needs just these two reports. The overview and insight pages
    /// already read them. Other pages read them only while the popover is open.
    package struct ActivityScope: Equatable, Sendable {
        fileprivate let context: HomeLayers.Context
        package let automatic: Bool
    }

    package struct ActivityReport: Sendable {
        package let scope: ActivityScope
        package let conclusions: [Conclusion]
        /// An unavailable timeline is distinct from an uneventful hour.
        package let timeline: [TimelineEntry]?
    }

    package var activityScope: ActivityScope? {
        guard store.status.isOpen else { return nil }
        return ActivityScope(context: HomeLayers.Context(store.info), automatic: page == .overview || insightVisible)
    }

    package var liveActivity: ActivityReport? {
        guard let scope = activityScope, scope.automatic, scope.context == insightContext else { return nil }
        return ActivityReport(scope: scope, conclusions: conclusions, timeline: timelineEntries)
    }

    package func readActivity() async -> ActivityReport? {
        guard let scope = activityScope, !Task.isCancelled else { return nil }
        if scope.automatic { return liveActivity }
        let hourAgo = UInt64(Date().timeIntervalSince1970 * 1000) - 3_600_000
        let c = store.connection
        async let t = try? c.call(Methods.insightTimeline, InsightTimelineQuery(network: scope.context.network, sinceMs: hourAgo))
        async let p = try? c.call(Methods.conclusionsList, ConclusionsQuery())
        let (history, held) = await (t, p)
        guard !Task.isCancelled, scope == activityScope else { return nil }
        return ActivityReport(scope: scope, conclusions: held ?? [], timeline: history?.entries)
    }

    /// What the home page's layers are drawn from, now.
    public func homeInput(now: Date = Date()) -> HomeLayers.Input {
        let members = Set((store.runtime?.groups.values).map { $0.flatMap(\.members) } ?? [])
        let latency = Dictionary(uniqueKeysWithValues: members.compactMap { m in store.latency(m).map { (m, $0) } })
        let current = insightContext == HomeLayers.Context(store.info)
        return HomeLayers.Input(
            info: store.info, runtime: store.runtime, latency: latency, roles: store.summary.roles,
            conclusions: current ? conclusions : [], networkNames: store.networks.mapValues(NetworkNames.label), outbounds: current ? outbounds : nil, services: current ? services : nil,
            findings: current ? findings : nil, timeline: current ? timeline : [], now: now)
    }

    public func rates(_ range: TrafficRange, now: Date = Date()) -> [RatePoint] {
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        switch range {
        case .minute: return store.seconds.map { Traffic.rate($0, now: nowMs) }
        case .hour: return minutes.map { Traffic.rate($0, now: nowMs) }
        case .day: return Traffic.hourlyToday(quarters, now: now)
        }
    }

    /// The fastest second in the range: the last minute's seconds, the last hour's minutes,
    /// or today's quarter hours.
    public func peak(_ range: TrafficRange, now: Date = Date()) -> (down: Double, up: Double) {
        switch range {
        case .minute: return Traffic.peak(store.seconds)
        case .hour: return Traffic.hourPeak(minutes, now: now)
        case .day:
            let midnight = Traffic.localMidnight(now)
            return Traffic.peak(quarters.lazy.filter { $0.timeMs >= midnight })
        }
    }

    public func today(now: Date = Date()) -> (down: UInt64, up: UInt64) {
        Traffic.todayTotals(quarters, now: now)
    }

    /// Where today's bytes went: through proxies, direct or into a mesh.
    public func todayDestinations(now: Date = Date()) -> HomeData.Destinations {
        Traffic.destinations(quarters, now: now)
    }

    /// This process's memory as Activity Monitor and `footprint` count it.
    public static func ownFootprint() -> UInt64? {
        var info = task_vm_info_data_t()
        var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size)
        let result = withUnsafeMutablePointer(to: &info) {
            $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
            }
        }
        return result == KERN_SUCCESS ? info.phys_footprint : nil
    }
}
