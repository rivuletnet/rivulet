import Foundation
import RivuletControl

/// Where the home page puts the kernel's conclusions.
/// The kernel decides what is a problem, its level, its object and its buttons; this only
/// says which part of the page draws it and in what tone. Every app draws by the same
/// rules, checked against `apps/fixtures/conclusions/`.
public enum HomeConclusions {
    /// Where a conclusion shows on the home page. The raw values are the fixture's.
    public enum Place: String, Sendable, CaseIterable {
        /// A card on top, with its buttons: what needs the user.
        case card
        /// A line under the network layer.
        case network
        /// A line under the nodes layer: nodes and groups.
        case node
        /// A line under the services layer.
        case site = "service"
        /// A line under the cards: what has no layer (subscriptions, rule sets, endpoints,
        /// the device, apps).
        case other = "below_card"
        /// Not on the home page.
        case none
    }

    /// How it is drawn: orange for what needs the user or tells why, grey for what the
    /// kernel handled, plain for what passed.
    public enum Tone: String, Sendable {
        // The raw values are the fixture's (`apps/fixtures/conclusions/expected.json`).
        case problem = "orange", quiet = "gray", plain, none
    }

    public static func place(_ level: ConclusionLevel, _ object: ConclusionObjectKind) -> Place {
        switch level {
        case .needsYou: return .card
        case .tellsWhy:
            switch object {
            case .network: return .network
            case .node, .group: return .node
            case .site: return .site
            default: return .other
            }
        case .handled:
            switch object {
            case .network: return .network
            case .node, .group: return .node
            // The device's (memory returned, recovered after waking) are only in 最近.
            default: return .none
            }
        default: return .none
        }
    }

    /// The tone of its place on the home page.
    public static func tone(_ level: ConclusionLevel) -> Tone {
        switch level {
        case .needsYou, .tellsWhy: .problem
        case .handled: .quiet
        default: .none
        }
    }

    /// Whether it is notified with the switches as they come: what needs the user, unless
    /// it was told before and came back; what tells why only once the user turns
    /// its switch on.
    public static func notifies(_ level: ConclusionLevel, quiet: Bool) -> Bool {
        level == .needsYou && !quiet
    }

    /// A conclusion as the home page draws it.
    public struct Line: Equatable, Sendable, Identifiable {
        public var conclusion: Conclusion
        public var place: Place
        public var tone: Tone
        /// The headline; for one the kernel handled, with what it does.
        public var text: String
        /// The numbers and the stage under the headline, when the kind has them.
        public var detail: String?
        /// The kernel's buttons.
        public var actions: [Attention.Action]
        public var id: String { conclusion.key }

        /// The headline and its numbers in one line, as a layer shows it.
        public var line: String { [text, detail].compactMap { $0 }.joined(separator: " · ") }
    }

    /// The conclusions that show on the home page, by place, in the kernel's order (most
    /// urgent first). A network's conclusions about another network than `current` stay off.
    public static func lines(_ conclusions: [Conclusion], current: String?, names: [String: String] = [:]) -> [Line] {
        conclusions.compactMap { c in
            let place = place(c.level, c.object.kind)
            guard place != .none else { return nil }
            if c.object.kind == .network, !c.object.name.isEmpty, let current, c.object.name != current { return nil }
            return line(c, place: place, names: names)
        }
    }

    static func line(_ c: Conclusion, place: Place, names: [String: String]) -> Line {
        let args = c.args ?? [:]
        let headline = ConclusionWords.headline(c.kind, c.text, args, names: names)
        let handled = c.level == .handled
        let detail = handled ? nil : ConclusionText.detail(c.kind.rawValue, args) { names[$0] }
        return Line(
            conclusion: c, place: place, tone: tone(c.level),
            text: handled ? ConclusionText.handled(headline, action: c.action?.rawValue) : headline,
            detail: AttentionWords.proseKinds.contains(c.kind.rawValue) ? nil : detail,
            actions: (c.buttons ?? []).compactMap { Attention.Action.of($0, args) })
    }

    // MARK: 最近

    /// A timeline entry in 最近, or nil for what it leaves out (`record_only`, kinds without
    /// a level).
    public static func recent(_ e: TimelineEntry, names: [String: String] = [:]) -> HomeLayers.Recent? {
        guard let level = e.level, level != .recordOnly else { return nil }
        func entry(_ kind: ConclusionKind, _ text: String, _ args: [String: String]?, action: ConclusionAction?, since: UInt64)
            -> HomeLayers.Recent
        {
            let headline = ConclusionWords.headline(kind, text, args ?? [:], names: names)
            let ongoing = e.endedMs == nil
            let tone: HomeLayers.Recent.Tone =
                switch level {
                case .tellsWhy: ongoing ? .problem : .quiet
                case .needsYou, .handled: .quiet
                default: .plain
                }
            return HomeLayers.Recent(
                atMs: since, endMs: e.endedMs, ongoing: ongoing,
                text: level == .handled ? ConclusionText.handled(headline, action: action?.rawValue) : headline,
                tone: tone, entry: e)
        }
        // What needs the user is a card while it holds; it comes here once it ended.
        if level == .needsYou, e.endedMs == nil, case .conclusionStarted = e.event.payload { return nil }
        if level == .needsYou, e.endedMs == nil, case .conclusionUpdated = e.event.payload { return nil }
        switch e.event.payload {
        case .conclusionStarted(let c), .conclusionUpdated(let c):
            return entry(c.kind, c.text, c.args, action: c.action, since: c.sinceMs)
        case .conclusionEnded(let c):
            return entry(c.kind, c.text, c.args, action: c.action, since: c.sinceMs)
        default:
            guard let words = LogEvent.render(e.event) else { return nil }
            // An event is over as it happens: what needs the user or the kernel handled is gray.
            let tone: HomeLayers.Recent.Tone =
                switch level {
                case .tellsWhy: .problem
                case .needsYou, .handled: .quiet
                default: .plain
                }
            return HomeLayers.Recent(atMs: e.atMs, endMs: nil, ongoing: false, text: words.text, tone: tone, entry: e)
        }
    }

    /// The handled events the nodes layer shows: an automatic group's switch in the last
    /// 15 minutes, newest first, one per group.
    public static func switches(_ timeline: [TimelineEntry], now: UInt64, names: [String: String] = [:]) -> [(group: String, text: String)] {
        let since = now > HomeLayers.switchWindowMs ? now - HomeLayers.switchWindowMs : 0
        var seen: Set<String> = []
        var out: [(String, String)] = []
        for e in timeline.reversed() where e.atMs >= since && e.level == .handled {
            guard case .groupSwitched(let s) = e.event.payload, s.network == .tcp, !seen.contains(s.group),
                let words = LogEvent.render(e.event)
            else { continue }
            seen.insert(s.group)
            out.append((s.group, words.text))
        }
        return out
    }
}

/// A conclusion's words from its text key (`conclusion.node_down`) and values.
public enum ConclusionWords {
    public static func headline(_ kind: ConclusionKind, _ text: String, _ args: [String: String], names: [String: String] = [:]) -> String {
        ConclusionText.headline(ConclusionText.key(kind.rawValue, text: text), args) { names[$0] }
    }

    /// The headline of a conclusion that holds.
    public static func headline(_ c: Conclusion, names: [String: String] = [:]) -> String {
        headline(c.kind, c.text, c.args ?? [:], names: names)
    }

    /// `10:05`, in local time.
    public static func clock(_ ms: UInt64) -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "HH:mm"
        return f.string(from: Date(timeIntervalSince1970: Double(ms) / 1000))
    }

}

extension ConclusionLevel: Comparable {
    /// Lowest first, as the kernel orders them; a level this app does not know lowest.
    var rank: Int {
        switch self {
        case .recordOnly: 0
        case .passing: 1
        case .handled: 2
        case .tellsWhy: 3
        case .needsYou: 4
        case .unknown: -1
        }
    }

    public static func < (a: ConclusionLevel, b: ConclusionLevel) -> Bool { a.rank < b.rank }
}
