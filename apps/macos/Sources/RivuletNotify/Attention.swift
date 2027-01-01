import Foundation
@_exported import RivuletControlBase

/// Something that needs the user, under the mark beside the page title: a short phrase and
/// the kernel's buttons. Shown only while it lasts; the list is empty when all is well.
public struct Attention: Identifiable, Equatable, Sendable {
    public enum Tone: Equatable, Sendable { case problem, waiting }
    public enum Action: Hashable, Sendable {
        case restoreCapture, updateManaged, temporaryDirect
        /// Opens what a log line would: a group on the nodes page, a rule set.
        case open(LogEvent.Link)
        /// Opens an endpoint's page.
        case openEndpoint(String)
        /// Logs a Tailscale endpoint in.
        case login(String)
        /// Opens a captive portal's login page.
        case openPortal(String)
        /// Opens a node subscription.
        case openSubscription(String)
        /// Opens the configuration, where the provider it follows as a whole is.
        case openProvider
        /// Puts back what an agent changed (`agent.undo`).
        case undoAgent(UInt64)
        /// Shows what an agent or a paired device changed.
        case openAgentChange(UInt64)
        /// Stops letting a paired device look at this one (`link.disallow`).
        case stopAccess(String)
        /// Shows a paired device.
        case openDevice(String)
        /// Takes an endpoint nobody wants out of the configuration, once confirmed.
        case removeEndpoint(String)
        /// Shows the newer version of the app.
        case openUpdate

        /// The kernel's button it is, whose words it shows; nil for opening an endpoint,
        /// which only a tap on a notification does, and for the app's own.
        public var button: ConclusionButton? {
            switch self {
            case .restoreCapture: .restoreCapture
            case .updateManaged: .retryManaged
            case .temporaryDirect: .temporaryDirect
            case .open(.ruleSet): .openRuleSet
            case .open: .openGroup
            case .openEndpoint, .undoAgent, .stopAccess, .removeEndpoint, .openUpdate: nil
            case .login, .openPortal: .login
            case .openSubscription, .openProvider: .openSubscription
            case .openDevice: .openDevice
            case .openAgentChange: .openChange
            }
        }

        public var title: String {
            switch self {
            case .undoAgent: L("撤销")
            case .openAgentChange: L("查看")
            case .stopAccess: TextTable.text(.message, "link_disallow")
            case .removeEndpoint: L("不要了")
            default: button.map { TextTable.text(.button, $0.rawValue) } ?? ""
            }
        }

        /// What the kernel's `button` does for a conclusion with these values; nil for a
        /// button this app does not know or without the value it needs.
        public static func of(_ button: ConclusionButton, _ args: [String: String]) -> Action? {
            switch button {
            case .openGroup: (args["group"] ?? args["outbound"]).map { .open(.outbound($0)) }
            case .login:
                if let portal = args["portal"] { .openPortal(portal) } else { args["endpoint"].map { .login($0) } }
            case .temporaryDirect: .temporaryDirect
            case .restoreCapture: .restoreCapture
            case .openRuleSet: args["rule_set"].map { .open(.ruleSet($0)) }
            case .retryManaged: .updateManaged
            case .openSubscription: args["managed"] == "true" ? .openProvider : args["subscription"].map { .openSubscription($0) }
            case .openDevice: args["device"].map { .openDevice($0) }
            case .openChange: args["change"].flatMap(UInt64.init).map { .openAgentChange($0) }
            case .unknown: nil
            }
        }
    }

    public var id: String
    public var tone: Tone
    public var text: String
    /// Its figures, under the words.
    public var detail: String?
    /// Its buttons, the first the main one.
    public var actions: [Action]
    public var action: Action? { actions.first }

    public init(id: String, tone: Tone, text: String, detail: String? = nil, actions: [Action]) {
        self.id = id
        self.tone = tone
        self.text = text
        self.detail = detail
        self.actions = actions
    }
}

/// What may change the system notifications: the kernel's attention items (whether they
/// are shown is the notifier's choice), and what only the app knows.
public enum Alert: Equatable, Sendable {
    case attentionRaised(AttentionItem)
    case attentionUpdated(AttentionItem)
    case attentionResolved(AttentionResolution)
    /// The kernel's list, read on connecting.
    case attentionListed([AttentionItem])
    /// When the subscriptions end, as the kernel knows it now.
    case subscriptionExpiries([SubscriptionReminders.Expiry])
    /// What agents changed, as the kernel lists it now.
    case agentChanges([AgentNotice])
    /// The kernel has been gone for the store's `disconnectGrace`, not on purpose.
    case disconnected(reason: String)
    /// The connection is open again.
    case reconnected
    /// A file sent to this device was saved at `url`; clicking shows it in Finder.
    case taildropReceived(name: String, from: String?, url: URL)
    /// A file sent to this device waits in the inbox of `endpoint` until the app takes it.
    case fileWaiting(endpoint: String, name: String, from: String, size: UInt64)
    /// None waits there any more.
    case filesTaken(endpoint: String)
    /// This newer version of the app is here, verified, and the user was not told of it yet.
    case updateReady(version: String)
    /// There is none to install, or none any more.
    case updateGone
}

/// What an agent changed, for a notification.
public struct AgentNotice: Equatable, Sendable {
    public var attention: Attention
    /// The first of its changes in a row, and the last.
    public var sinceMs: UInt64
    public var atMs: UInt64
    /// What a tap opens.
    public var target: Attention.Action

    public init(_ attention: Attention, sinceMs: UInt64, atMs: UInt64, target: Attention.Action) {
        self.attention = attention
        self.sinceMs = sinceMs
        self.atMs = atMs
        self.target = target
    }
}

/// Words for rule-set failures.
public enum RuleSetText {
    /// The reason whose phrase names a kind of download failure.
    static func reasonKey(_ category: String) -> String {
        switch category {
        case "status": "download.status/unknown"
        case "too_large": "download.too_large"
        case "invalid_content": "rule_set.invalid_content"
        case "read": "resource.read"
        case "cache": "download.no_cached_content"
        default: "download.\(category)"
        }
    }

    public static func category(_ c: RuleSetErrorKind) -> String {
        TextTable.phrase(.reason, reasonKey(c.rawValue)).flatMap { $0.isEmpty ? nil : $0 } ?? c.rawValue
    }
}
