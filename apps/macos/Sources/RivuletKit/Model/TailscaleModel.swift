import Foundation
import Observation
import RivuletControl

/// A file another device sent, as the Tailscale page lists it under its sender.
public struct ReceivedFile: Equatable, Sendable {
    public var filename: String
    /// The sending device's name.
    public var from: String
    /// The endpoint it came in through; devices of two may share a name.
    public var endpoint: String
    public var size: UInt64
    public var atMs: UInt64
    /// Where the app saved it, once it did.
    public var url: URL?

    public init(filename: String, from: String, endpoint: String, size: UInt64, atMs: UInt64, url: URL? = nil) {
        self.filename = filename
        self.from = from
        self.endpoint = endpoint
        self.size = size
        self.atMs = atMs
        self.url = url
    }
}

/// What the device list keeps: all of them, or only those online, offering an exit, or
/// taking files.
public struct TailscaleFilter: Equatable, Sendable {
    public var scope = PeerScope.all
    public var online: Bool {
        get { scope == .online || scope == .direct || scope == .relay }
        set { scope = newValue ? .online : .all }
    }
    public var exit = false
    public var files = false

    public init(online: Bool = false, exit: Bool = false, files: Bool = false) {
        self.online = online
        self.exit = exit
        self.files = files
    }

    public var isEmpty: Bool { scope == .all && !exit && !files }

    func matchesRoles(_ p: TailscalePeer) -> Bool {
        (!exit || p.exitNode) && (!files || p.taildropTarget == true)
    }

    public func keeps(_ p: TailscalePeer) -> Bool {
        matchesRoles(p) && scope.includes(online: p.online, path: p.path)
    }

    /// `只看在线 · 出口节点`: what it keeps, nil when it keeps all.
    public var summary: String? {
        var parts: [String] = []
        switch scope {
        case .all: break
        case .online: parts.append(L("只看在线"))
        case .direct: parts.append(TextTable.text(.word, "mode.direct"))
        case .relay: parts.append(L("中继"))
        case .offline: parts.append(L("离线"))
        }
        if exit { parts.append(L("出口节点")) }
        if files { parts.append(L("能收文件")) }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }
}

/// The Mac's Tailscale page: the endpoint shown, the list's search and filter, the device
/// open in the details, and whether the card shows its secondary facts.
@MainActor @Observable
public final class TailscaleModel {
    @ObservationIgnored public let store: KernelStore
    /// The endpoint by tag, when there are several; the first otherwise.
    public var endpoint: String? {
        didSet {
            if endpoint != oldValue {
                search = ""
                localFilter = nil
                selection = nil
                more = false
            }
        }
    }
    public var search = ""
    /// The Mac remembers the selected tab for each endpoint. A search, role
    /// filter or a device revealed from a log is local to the open window.
    @ObservationIgnored package var scopePreferences: UserDefaults?
    private var localFilter: TailscaleFilter?
    private var scopeKey: String? { shownName.map { "tailscale.scope.\($0)" } }

    public var filter: TailscaleFilter {
        get {
            if let localFilter { return localFilter }
            var initial = TailscaleFilter()
            if let scopePreferences, let key = scopeKey, let raw = scopePreferences.string(forKey: key) {
                initial.scope = PeerScope(rawValue: raw) ?? .all
            }
            return initial
        }
        set {
            if let scopePreferences, let key = scopeKey, newValue.scope != filter.scope {
                if newValue.scope == .all { scopePreferences.removeObject(forKey: key) }
                else { scopePreferences.set(newValue.scope.rawValue, forKey: key) }
            }
            localFilter = newValue
        }
    }

    /// The device open in the details, by identifier.
    public var selection: String?
    /// The card's MagicDNS, files, local network and port mapping.
    public var more = false
    /// The endpoint's settings on this device, in a sheet.
    public var editing = false
    /// A new endpoint's login: asked for once it is waiting, its page opened once it comes.
    public var loggingIn: String? {
        didSet { if oldValue != loggingIn { loginAsked = nil } }
    }
    @ObservationIgnored private var loginAsked: String?

    public init(store: KernelStore) {
        self.store = store
    }

    /// The endpoint's status; nil while a new one has none yet.
    public var status: TailscaleStatus? {
        guard let endpoint else { return store.tailscale.first }
        return store.tailscale.first { $0.name == endpoint }
    }

    /// The endpoint shown, by name.
    public var shownName: String? {
        endpoint ?? store.tailscale.first?.name ?? store.endpoints.first { $0.type == EndpointKind.tailscale }?.name
    }

    /// Goes on with a new endpoint's login as its status arrives: asks the kernel for the
    /// login page once it waits for one, and gives back the page's address once there.
    public func continueLogin() -> URL? {
        guard let name = loggingIn, let s = store.tailscale.first(where: { $0.name == name }) else { return nil }
        switch s.state {
        case .needsLogin:
            if let url = s.loginUrl.flatMap(URL.init(string:)) {
                loggingIn = nil
                return url
            }
            if loginAsked != name {
                loginAsked = name
                store.tailscaleLogin(name)
            }
        case .running, .needsApproval:
            loggingIn = nil
        default:
            break
        }
        return nil
    }

    /// The devices the search and the filter keep: online first, then by name.
    public var directory: PeerDirectory<TailscalePeer> {
        let filter = filter
        let query = search.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return PeerDirectory(status?.peers ?? [], scope: filter.scope,
                             matches: { filter.matchesRoles($0) && $0.matchesNormalized(query) },
                             status: { ($0.online, $0.path) }, order: TailscalePeer.listOrder)
    }

    public var shown: [TailscalePeer] { directory.rows }

    public var narrowed: Bool { !filter.isEmpty || !search.trimmingCharacters(in: .whitespaces).isEmpty }

    public var selected: TailscalePeer? {
        guard let selection else { return nil }
        return status?.peers.first { $0.id == selection }
    }

    /// Chooses the device a log line or another page names: its endpoint, then it.
    /// Whether one of them has it.
    @discardableResult
    public func choose(named name: String) -> Bool {
        for ts in store.tailscale {
            if let p = ts.peers.first(where: { $0.named(name) }) {
                endpoint = ts.name
                if !filter.keeps(p) { localFilter = TailscaleFilter() }
                if !p.matches(search) { search = "" }
                selection = p.id
                return true
            }
        }
        return false
    }
}

extension TailscalePeer {
    /// Whether a log's name for a device is this one: its name, its host name, or either
    /// without the tailnet's suffix.
    public func named(_ n: String) -> Bool {
        let short = { (s: String) in s.split(separator: ".").first.map(String.init) ?? s }
        return name == n || hostname == n || short(name) == n || short(hostname) == n || addresses.contains(n)
    }
}

extension PeerText {
    /// The grey line under a device's name: `macOS 15.2 · 100.64.0.2`.
    public static func line(_ p: TailscalePeer) -> String {
        [system(p), p.addresses.first].compactMap { $0 }.joined(separator: " · ")
    }

    /// `macOS 15.2`, `Linux`.
    public static func system(_ p: TailscalePeer) -> String {
        [osName(p.os), p.osVersion].compactMap { $0 }.joined(separator: " ")
    }

    /// An offline device's right side: `3 小时前在线`, or `离线`.
    public static func lastOnline(_ p: TailscalePeer, now: Date) -> String {
        guard let seen = p.lastSeenMs else { return L("离线") }
        let ago = Format.ago(seen, now: now)
        return ago == L("刚刚") ? L("刚刚在线") : L("%@在线", ago)
    }

    /// A role a device has beside its name: a symbol and what it says on hover.
    public struct Role: Equatable, Sendable {
        public var symbol: String
        public var text: String
        public var active: Bool
    }

    /// Its exit node and subnet roles, in that order.
    public static func roles(_ p: TailscalePeer) -> [Role] {
        var out: [Role] = []
        if p.exitNode {
            let inUse = p.exitNodeInUse == true
            out.append(Role(symbol: "arrow.up.forward.circle", text: inUse ? L("出口节点，正在用") : L("可当出口节点"), active: inUse))
        }
        if !p.subnets.isEmpty {
            let text = L("子网 ") + p.subnets.joined(separator: L("、")) + (p.subnetsAccepted ? "" : L("（本机未接受）"))
            out.append(Role(symbol: "point.3.filled.connected.trianglepath.dotted", text: text, active: false))
        }
        return out
    }
}

extension ExitNodeText {
    /// The devices the exit node menu offers: those offering themselves, by name.
    public static func options(_ s: TailscaleStatus) -> [TailscalePeer] {
        s.peers.filter(\.exitNode).sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    /// The device in use as the exit node, by identifier; nil for none.
    public static func current(_ s: TailscaleStatus) -> String? {
        guard s.exitNodeOff != true, let exit = s.exitNode else { return nil }
        return s.peers.first { $0.name == exit.peer || $0.named(exit.selector) }?.id ?? "?\(exit.selector)"
    }

    /// The name of the exit node in this device's settings, when the one chosen in the app is another: what
    /// the small 恢复 button beside the menu brings back.
    public static func restorable(_ s: TailscaleStatus) -> String? {
        guard let configured = s.configuredExitNode else { return nil }
        guard s.exitNodeOff == true || s.exitNode?.chosen == true else { return nil }
        return shortTailnetName(configured, suffix: s.magicDnsSuffix)
    }
}

extension KernelStore {
    /// The exit node menu's choice: a device, or none. Choosing the device in this device's
    /// settings, or none when they name none, drops the app's choice so the settings
    /// apply; none over a set one is a choice of its own.
    public func chooseExitNode(_ peer: TailscalePeer?, in status: TailscaleStatus) {
        if let peer {
            useExitNode(peer, in: status)
        } else if status.configuredExitNode != nil {
            turnOffExitNode(endpoint: status.name)
        } else {
            setExitNode(nil, endpoint: status.name)
        }
    }

    /// The files `peer` of `endpoint` sent, newest first.
    public func received(from peer: TailscalePeer, endpoint: String) -> [ReceivedFile] {
        received.filter { $0.endpoint == endpoint && peer.named($0.from) }.reversed()
    }
}
