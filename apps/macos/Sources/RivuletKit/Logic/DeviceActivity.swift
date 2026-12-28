import Foundation
import RivuletControl

/// The colour a notice wears, by what it asks of the reader, the most urgent first. As the kernel's levels of the
/// attention table (`attention.list`).
package enum NoticeTone: Int, Sendable {
    /// It keeps traffic from getting through now.
    case problem
    /// It waits for the user, without hurry.
    case action
    /// Slower than usual, or told ahead of time.
    case watch
    /// Done already, by an agent or the kernel. Nothing is wrong.
    case done

    static func of(_ level: AttentionLevel) -> Self {
        switch level {
        case .connectivity: .problem
        case .needsAction: .action
        default: .watch
        }
    }

    static func of(_ kind: ConclusionKind) -> Self {
        switch kind {
        case .nodeDown, .groupDown, .captureExternal, .captivePortal, .subscriptionExpired, .subscriptionUsedUp: .problem
        case .ruleSetEmpty, .tailscaleNeedsLogin, .tailscaleNeedsApproval, .managedFailed, .subscriptionExpiring: .action
        default: .watch
        }
    }
}

/// The live attention stream can arrive before the next conclusions report.
package struct DeviceActivity {
    package struct Item: Identifiable {
        package let attention: Attention
        package let conclusion: Conclusion?
        package let since: UInt64?
        /// Where what it is about is told in full. The buttons are for doing something about it.
        package let target: Attention.Action?
        package let tone: NoticeTone
        /// What it is about, when that says more than its tone.
        package let object: AppObject?
        /// It was told before and came back.
        package let quiet: Bool
        /// It is told once the app is in use, however long ago it began.
        package let waits: Bool
        package var id: String { attention.id }

        package init(
            _ attention: Attention, tone: NoticeTone, conclusion: Conclusion? = nil, since: UInt64? = nil, quiet: Bool? = nil, waits: Bool = false,
            target: Attention.Action? = nil, object: AppObject? = nil
        ) {
            self.attention = attention
            self.tone = tone
            self.object = object
            self.quiet = quiet ?? false
            self.waits = waits
            self.conclusion = conclusion
            self.since = since
            self.target = target
        }
    }

    /// What needs the user.
    package var pending: [Item] = []
    /// What tells why something is slow or fails, and what is under way.
    package var noted: [Item] = []
    /// What agents changed lately, and a newer version of the app.
    package var changes: [Item] = []
    /// All of them, the most urgent first.
    package var notices: [Item] {
        (pending + noted + changes).enumerated().sorted { ($0.element.tone.rawValue, $0.offset) < ($1.element.tone.rawValue, $1.offset) }.map(\.element)
    }

    @MainActor package init(store: KernelStore, report: WindowModel.ActivityReport?) {
        self.init(
            conclusions: report?.conclusions ?? [], current: store.info?.network?.id,
            names: store.networks.mapValues(NetworkNames.label), held: store.status.isOpen ? store.attention : [],
            capture: store.captureLook, managed: store.status.isOpen ? store.managed : nil)
        guard store.status.isOpen else { return }
        noted += store.attention.compactMap { item in
            DeviceLinks.notice(item).map { Item($0, tone: .watch, since: item.sinceMs, target: Attention.Action.subject(item), object: .looking) }
        }
        // Another change of the same agent is news again.
        changes = store.agentChanges.map {
            Item(AgentChangeText.notice($0), tone: .done, since: $0.atMs, target: .openAgentChange($0.id))
        }
        if let version = store.updateReady?.version {
            changes.append(Item(
                Attention(id: "update:\(version)", tone: .waiting, text: UpdateLook.new(version), actions: []), tone: .done,
                waits: store.updateTold != version, target: .openUpdate, object: .update))
        }
    }

    package init(
        conclusions: [Conclusion], current network: String?, names: [String: String] = [:],
        held: [AttentionItem] = [], capture: CaptureLook? = nil, managed: ManagedStatus? = nil
    ) {
        var seen = Set<String>()
        let lines = HomeConclusions.lines(conclusions, current: network, names: names)
        for line in lines where line.conclusion.level > .handled {
            let c = line.conclusion
            // As attention.list names it, whose captive portal is always "direct" while the
            // conclusion names the network the portal belongs to.
            let key = c.kind == .captivePortal ? "captive_portal:direct" : "\(c.kind.rawValue):\(c.object.name)"
            guard seen.insert(key).inserted else { continue }
            let attention = Attention(id: key, tone: .problem, text: line.text, detail: line.detail, actions: line.actions)
            let item = Item(attention, tone: .of(c.kind), conclusion: c, since: c.sinceMs, quiet: c.quiet, target: Self.target(c.object, c.args, network: network))
            if line.place == .card { pending.append(item) } else { noted.append(item) }
        }
        func add(_ item: Attention, to list: inout [Item]) {
            guard seen.insert(item.id).inserted else { return }
            let source = held.first { $0.key == item.id }
            // Without an item of the kernel's: capture that does not match, or a first download.
            let tone = source.map { NoticeTone.of($0.level) } ?? (item.tone == .waiting ? .watch : .problem)
            list.append(Item(item, tone: tone, since: source?.sinceMs, quiet: source?.quiet, target: source.flatMap(Attention.Action.subject)))
        }
        for item in Attention.items(held, capture: capture, managed: managed, networkName: { names[$0] }) {
            if item.id == "capture", lines.contains(where: { $0.conclusion.kind == .captureExternal }) { continue }
            // A first download in progress needs no user action.
            if item.id == "managed" { add(item, to: &noted) } else { add(item, to: &pending) }
        }
        for item in Attention.reasons(held, networkName: { names[$0] }) { add(item, to: &noted) }
    }

    package static func target(_ object: ConclusionObject, _ args: [String: String]?, network: String?) -> Attention.Action? {
        let name = object.name
        switch object.kind {
        case .subscription: return args?["managed"] == "true" ? .openProvider : .openSubscription(name)
        case .ruleSet: return .open(.ruleSet(name))
        case .endpoint: return .openEndpoint(name)
        case .network: return (name.isEmpty ? network : name).map { .open(.network($0)) }
        case .site: return .open(.service(name))
        case .node, .group: return .open(.outbound(name))
        default: return nil
        }
    }

    /// Show a conclusion once per occurrence, even across overlapping snapshots.
    /// What still holds is among the notices.
    package func recent(
        _ entries: [TimelineEntry], now: UInt64, network: String?, names: [String: String] = [:], history: [HistoryEntry] = []
    ) -> [HomeLayers.Recent] {
        struct Occurrence: Hashable {
            let key: String
            let since: UInt64
        }
        let since = now > 3_600_000 ? now - 3_600_000 : 0
        let held = Set(noted.compactMap { $0.conclusion?.key })
        var seen = Set<Occurrence>()
        var events = Set<TimelineEntry>()
        return entries.sorted { ($0.endedMs ?? $0.atMs) > ($1.endedMs ?? $1.atMs) }.compactMap { entry in
            guard (since...now).contains(entry.endedMs ?? entry.atMs) else { return nil }
            if let network, let other = entry.networkId, other != network { return nil }
            // A temporary change and a switch have events of their own that say what they are for.
            if case .configApplied(let v) = entry.event.payload, let source = v.source, KernelStore.toldApart.contains(source) { return nil }
            // Older kernels had no timeline level for these handled events.
            var e = entry
            if e.level == nil {
                switch e.event.payload {
                case .memoryReclaimed, .groupSwitched, .systemResumed: e.level = .handled
                default: return nil
                }
            }
            guard var row = HomeConclusions.recent(e, names: names) else { return nil }
            switch e.event.payload {
            case .conclusionStarted(let c), .conclusionUpdated(let c):
                guard e.endedMs != nil || !held.contains(c.key), seen.insert(Occurrence(key: c.key, since: c.sinceMs)).inserted else { return nil }
            case .conclusionEnded(let c):
                guard seen.insert(Occurrence(key: c.key, since: c.sinceMs)).inserted else { return nil }
            default:
                guard events.insert(e).inserted else { return nil }
                if case .configApplied(let change) = e.event.payload,
                   let entry = ConfigText.made(change, in: history), ConfigText.saysWhatChanged(entry) {
                    let version = ConfigText.version(entry)
                    row.text = version.title
                    let actor = LogEvent.who(entry.actor, account: entry.account)
                    let detail = [version.detail, actor == ConfigText.source(entry.source) ? nil : actor].compactMap { $0 }
                    if !detail.isEmpty { row.detail = detail.joined(separator: " · ") }
                }
            }
            return row
        }
    }
}

/// Which notices are news: each is told once, and only when it began within the last minute
/// while the app shows them, as the system's notifications do (``Notifier/catchUpMs``), or
/// waits for the app to be in use. The rest are in the toolbar from the start.
package struct NoticeArrivals {
    private var known: [String: UInt64] = [:]

    package init() {}

    package mutating func take(_ items: [DeviceActivity.Item], now: UInt64, showing: Bool) -> [String] {
        items.compactMap { item in
            if item.waits {
                guard showing, known.updateValue(now, forKey: item.id) == nil else { return nil }
                return item.id
            }
            // The two reports may date one occurrence differently: only a later start is news.
            guard let since = item.since, since > known[item.id] ?? 0 else { return nil }
            known[item.id] = since
            return showing && !item.quiet && since + 60_000 >= now ? item.id : nil
        }
    }
}

extension WindowModel {
    /// The clock lists events as well as conclusions. Only a network or finding
    /// belongs in Discoveries by default.
    package func openActivity(_ entry: TimelineEntry) {
        func conclusion(_ kind: ConclusionKind, _ object: ConclusionObject, _ args: [String: String]?) {
            switch kind {
            case .captureExternal: page = .overview
            case .managedFailed: perform(.openProvider)
            case .flowLimit: openActiveConnections()
            case .stateNotSaved: page = .logs
            case .deviceViewing: perform(.openDevice(args?["device"] ?? object.name))
            case .changeLeft:
                if let id = args?["change"].flatMap(UInt64.init) { perform(.openAgentChange(id)) }
                else { history() }
            default:
                if let action = DeviceActivity.target(object, args, network: entry.networkId) { perform(action) }
                else if object.kind == .app { choose([LinkPoint(.source("app", object.name), object.name)]) }
                else { page = .logs }
            }
        }
        func history() {
            visit(.config) { $0.config?.showHistory(for: entry) }
        }
        switch entry.event.payload {
        case .conclusionStarted(let c), .conclusionUpdated(let c): conclusion(c.kind, c.object, c.args)
        case .conclusionEnded(let c): conclusion(c.kind, c.object, c.args)
        case .configApplied, .profileChanged, .overlayAdded, .overlayRemoved, .overlayExpired, .overlayInvalidated:
            history()
        case .configProblem, .managedPending, .managedFailed, .followChanged: perform(.openProvider)
        case .selectorChanged(let change): openLog(.outbound(change.group))
        case .modeChanged, .captureChanged: page = .overview
        default:
            if let target = InsightPage.destination(entry, input: homeInput()) { openInsight(target) }
            else if case .groupSwitched(let change) = entry.event.payload { openLog(.outbound(change.group)) }
            else { page = .logs }
        }
    }
}
