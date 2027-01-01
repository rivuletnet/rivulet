import Foundation
import RivuletControlBase

/// What an attention item says: its log line, its row under the attention mark and its
/// notification, on macOS and iOS, all in the text table's words (``ConclusionText``). It
/// writes the measured numbers and the stage, never a ratio.
public struct AttentionWords: Equatable, Sendable {
    /// The object and what holds for it: the notification's title, the start of the log
    /// line, the mark's row.
    public var headline: [LogEvent.Part]
    /// The line under it: the numbers and the stage, or what it means.
    public var detail: String?
    /// What the log line shows beside it.
    public var fields: [LogEvent.Field] = []
    /// The detail is words, not figures: the mark's row and the home page leave it out.
    var prose = false

    /// The notification's body.
    public var body: String { detail ?? "" }

    /// The figures under the mark's row.
    public var figures: String? { prose ? nil : detail }

    /// The log line's words.
    public var logParts: [LogEvent.Part] {
        headline + (detail.map { [.text(" · \($0)")] } ?? [])
    }

    /// The headline as plain words, networks by their names.
    public func title(networkName: (String) -> String? = { _ in nil }) -> String {
        headline.map { part in
            if case .link(let text, .network(let id)) = part { return networkName(id) ?? text }
            return part.text
        }.joined()
    }

    /// The kinds whose line under the headline says what it means rather than numbers.
    public static let proseKinds: Set<String> = ["capture_external", "tailscale_needs_login", "tailscale_needs_approval"]

    public static func of(_ item: AttentionItem) -> AttentionWords {
        let (kind, args) = ConclusionText.of(item)
        return of(kind: kind, text: item.text, args: args, raw: item.payload.kind)
    }

    public static func of(_ resolution: AttentionResolution) -> AttentionWords {
        let (kind, args) = ConclusionText.of(resolution)
        return of(kind: kind, text: resolution.text, args: args, raw: resolution.payload.kind)
    }

    static func of(kind: String, text: String, args: [String: String], raw: String) -> AttentionWords {
        guard !kind.isEmpty, TextTable.conclusion[kind] != nil else {
            return AttentionWords(headline: [.text(raw)], detail: nil)
        }
        return AttentionWords(
            headline: ConclusionText.headlineParts(ConclusionText.key(kind, text: text), args), detail: ConclusionText.detail(kind, args),
            prose: proseKinds.contains(kind))
    }
}

/// The groups of notifications the settings turn on and off, by the level the kernel
/// gives: what needs the user by kind, on by default; what only tells why under one
/// switch, off by default; and the messages.
public enum NotificationTopic: String, CaseIterable, Sendable {
    // Needs you.
    case nodes, network, capture, subscriptions, ruleSets, tailscale
    // Tells why.
    case tellsWhy
    // Messages.
    case devices, taildrop, disconnect
    /// The Mac's app only: the phones update theirs elsewhere.
    case update

    /// The topics of what needs the user.
    public static let needsYou: [NotificationTopic] = [.nodes, .network, .capture, .subscriptions, .ruleSets, .tailscale]
    /// The messages, which are not conclusions.
    public static let messages: [NotificationTopic] = [.devices, .taildrop, .disconnect, .update]

    public var title: String {
        switch self {
        case .nodes: L("节点和组")
        case .network: TextTable.text(.objectKind, "network")
        case .capture: L("接管")
        case .subscriptions: TextTable.text(.objectKind, "subscription")
        case .ruleSets: TextTable.text(.objectKind, "rule_set")
        case .tailscale: "Tailscale"
        case .tellsWhy: TextTable.text(.level, "tells_why")
        case .devices: L("有设备在查看")
        case .taildrop: L("收到文件")
        case .disconnect: L("Rivulet 已断开")
        case .update: TextTable.text(.message, "update.title")
        }
    }

    /// Whether its switch is on before the user touches it.
    public var onByDefault: Bool { self != .tellsWhy }

    /// Where its switch is kept. The four the app had before keep their keys.
    public var defaultsKey: String {
        switch self {
        case .ruleSets: "notifyRuleSets"
        case .tailscale: "notifyTailscale"
        case .disconnect: "notifyDisconnect"
        case .taildrop: "notifyTaildrop"
        default: "notify.\(rawValue)"
        }
    }

    /// The group of an item's notification, by the level the kernel gives it; nil for the
    /// levels never notified and kinds this app does not know.
    public static func of(_ item: AttentionItem) -> NotificationTopic? {
        if case .deviceViewing = item.payload { return .devices }
        switch item.conclusionLevel {
        case .tellsWhy: return .tellsWhy
        case .needsYou: break
        default: return nil
        }
        switch item.payload {
        case .nodeDown, .groupDown, .nodeSlow: return .nodes
        case .captivePortal, .localNetworkSlow, .localNetworkFailing, .dnsSlow, .dnsFailing, .serviceDown, .flowLimit, .stateNotSaved, .changeLeft: return .network
        case .captureExternal: return .capture
        case .subscriptionExpiring, .subscriptionExpired, .subscriptionQuotaLow, .subscriptionUsedUp, .managedFailed: return .subscriptions
        case .ruleSetEmpty: return .ruleSets
        case .tailscaleNeedsLogin, .tailscaleNeedsApproval: return .tailscale
        case .deviceViewing: return .devices
        case .unknown: return nil
        }
    }

    /// Whether `item` is worth a notification by itself, before the user's switches: a level
    /// that is notified, and not quiet (it was told before and came back). Not a network
    /// that wants a login: the system opens the login page itself.
    public static func notifies(_ item: AttentionItem) -> Bool {
        if case .captivePortal = item.payload { return false }
        return item.quiet != true && of(item) != nil
    }
}

/// How much a notification interrupts.
public enum NotificationLevel: String, Equatable, Sendable {
    /// Through focus: connections fail now.
    case timeSensitive
    case active
    /// Into the list, without a banner or sound: said ahead.
    case passive

    public static func of(_ level: AttentionLevel) -> NotificationLevel {
        switch level {
        case .connectivity: .timeSensitive
        case .headsUp, .notice: .passive
        default: .active
        }
    }
}

extension Attention.Action {
    /// An item's buttons, as the kernel names them, the first the main one, and the app's own.
    public static func of(_ item: AttentionItem) -> [Attention.Action] {
        let args = ConclusionText.of(item).args
        let kernels = (item.buttons ?? []).compactMap { of($0, args) }
        switch item.payload {
        case .tailscaleNeedsLogin(let t): return kernels + [.removeEndpoint(t.endpoint)]
        // A tap shows the device already.
        case .deviceViewing(let v): return [.stopAccess(v.device)]
        default: return kernels
        }
    }

    /// What a tap on an item's notification opens: its main button when that opens
    /// something, else the object it is about.
    public static func target(_ item: AttentionItem) -> Attention.Action? {
        if let first = of(item).first, case .open = first { return first }
        switch item.payload {
        case .nodeDown(let n): return .open(.outbound(n.group ?? n.outbound))
        case .nodeSlow(let n): return .open(.outbound(n.group ?? n.outbound))
        default: return subject(item)
        }
    }

    /// The page of what an item is about: a node's own, not its group's.
    public static func subject(_ item: AttentionItem) -> Attention.Action? {
        switch item.payload {
        case .nodeDown(let n): return .open(.outbound(n.outbound))
        case .groupDown(let g): return .open(.outbound(g.group))
        case .nodeSlow(let n): return .open(.outbound(n.outbound))
        case .ruleSetEmpty(let r): return .open(.ruleSet(r.ruleSet))
        case .tailscaleNeedsLogin(let t), .tailscaleNeedsApproval(let t): return .openEndpoint(t.endpoint)
        case .serviceDown(let s): return .open(.service(s.service))
        case .localNetworkSlow(let l): return .open(.network(l.network))
        case .localNetworkFailing(let l): return .open(.network(l.network))
        case .dnsSlow(let d): return .open(.network(d.network))
        case .dnsFailing(let d): return .open(.network(d.network))
        case .deviceViewing(let v): return .openDevice(v.device)
        case .changeLeft(let c): return .openAgentChange(c.change)
        case .subscriptionExpiring(let s), .subscriptionExpired(let s): return s.managed == true ? .openProvider : .openSubscription(s.subscription)
        case .subscriptionQuotaLow(let q), .subscriptionUsedUp(let q): return q.managed == true ? .openProvider : .openSubscription(q.subscription)
        default: return nil
        }
    }

    /// The action as a notification carries it.
    public var encoded: String {
        switch self {
        case .restoreCapture: "restore_capture"
        case .updateManaged: "update_managed"
        case .temporaryDirect: "temporary_direct"
        case .login(let name): "login:\(name)"
        case .openPortal(let url): "portal:\(url)"
        case .openSubscription(let name): "subscription:\(name)"
        case .openProvider: "provider"
        case .openEndpoint(let name): "endpoint:\(name)"
        case .open(.outbound(let tag)): "outbound:\(tag)"
        case .open(.ruleSet(let tag)): "rule_set:\(tag)"
        case .open(.service(let name)): "service:\(name)"
        case .open(.network(let id)): "network:\(id)"
        case .open(.peer(let name)): "peer:\(name)"
        case .undoAgent(let id): "undo_agent:\(id)"
        case .openAgentChange(let id): "agent:\(id)"
        case .stopAccess(let id): "stop_access:\(id)"
        case .openDevice(let id): "device:\(id)"
        case .removeEndpoint(let name): "remove_endpoint:\(name)"
        case .openUpdate: "update"
        }
    }

    public init?(encoded: String) {
        switch encoded {
        case "restore_capture": self = .restoreCapture
        case "update_managed": self = .updateManaged
        case "temporary_direct": self = .temporaryDirect
        case "provider": self = .openProvider
        case "update": self = .openUpdate
        default:
            guard let colon = encoded.firstIndex(of: ":") else { return nil }
            let value = String(encoded[encoded.index(after: colon)...])
            switch encoded[..<colon] {
            case "login": self = .login(value)
            case "portal": self = .openPortal(value)
            case "subscription": self = .openSubscription(value)
            case "endpoint": self = .openEndpoint(value)
            case "outbound": self = .open(.outbound(value))
            case "rule_set": self = .open(.ruleSet(value))
            case "service": self = .open(.service(value))
            case "network": self = .open(.network(value))
            case "peer": self = .open(.peer(value))
            case "stop_access": self = .stopAccess(value)
            case "device": self = .openDevice(value)
            case "remove_endpoint": self = .removeEndpoint(value)
            case "undo_agent":
                guard let id = UInt64(value) else { return nil }
                self = .undoAgent(id)
            case "agent":
                guard let id = UInt64(value) else { return nil }
                self = .openAgentChange(id)
            default: return nil
            }
        }
    }

    /// Its kind, the notification category it is a button of: the kernel's button, or the
    /// app's own.
    public var category: String? {
        switch self {
        case .undoAgent: "undo_agent"
        case .openAgentChange: "agent"
        case .stopAccess: "stop_access"
        default: button?.rawValue
        }
    }

    /// The category of a notification with these buttons, of which it shows two at most.
    public static func category(_ buttons: [Attention.Action]) -> String? {
        guard let id = buttons.first?.category else { return nil }
        if case .removeEndpoint? = buttons.dropFirst().first { return id + unwanted }
        return id
    }

    private static let unwanted = "_or_remove"

    /// A device that looks at this one: the one notification with a button on a phone, where a
    /// tap opens the page that has the others.
    public static var looking: (id: String, titles: [String]) { ("stop_access", [Self.stopAccess("").title]) }

    /// Every category and its buttons' titles.
    public static var categories: [(id: String, titles: [String])] {
        ConclusionButton.knownCases.map { ($0.rawValue, [TextTable.text(.button, $0.rawValue)]) }
            + [Self.undoAgent(0), .openAgentChange(0)].compactMap { action in action.category.map { ($0, [action.title]) } }
            + [[Self.login(""), .removeEndpoint("")]].compactMap { both in category(both).map { ($0, both.map(\.title)) } }
            + [looking]
    }
}
