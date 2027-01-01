import Foundation
import Observation
import RivuletControl

/// Counts describe the same search results as the rows. A missing control-plane
/// status is not proof of a lost connection or of a particular route.
public enum PeerScope: String, CaseIterable, Hashable, Sendable {
    case all, online, direct, relay, offline

    func includes(online: Bool?, path: TailscalePath?) -> Bool {
        switch self {
        case .all: true
        case .online: online == true
        case .direct: online == true && path == .direct
        case .relay: online == true && path == .relay
        case .offline: online == false
        }
    }
}

public struct PeerDirectory<Peer> {
    /// Of what is not known of any peer there is none.
    public private(set) var counts: [PeerScope: Int] = [:]
    public private(set) var rows: [Peer] = []

    init(_ peers: [Peer], scope: PeerScope, matches: (Peer) -> Bool,
         status: (Peer) -> (Bool?, TailscalePath?), order: ((Peer, Peer) -> Bool)? = nil) {
        let scopes = PeerScope.allCases
        for peer in peers where matches(peer) {
            let (online, path) = status(peer)
            for item in scopes where item.includes(online: online, path: path) {
                counts[item, default: 0] += 1
                if scope == item { rows.append(peer) }
            }
        }
        if peers.isEmpty || peers.contains(where: { status($0).0 != nil }) {
            for item in scopes where counts[item] == nil { counts[item] = 0 }
        } else if counts[.all] == nil { counts[.all] = 0 }
        if let order { rows.sort(by: order) }
    }
}

extension WireGuardView {
    public func directory(search: String, scope: PeerScope) -> PeerDirectory<Peer> {
        let q = search.trimmingCharacters(in: .whitespacesAndNewlines)
        return PeerDirectory(peers, scope: scope, matches: { peer in
            q.isEmpty || peer.publicKey.contains(q) || WireGuardKey.short(peer.publicKey).contains(q)
                || peer.endpoint?.localizedCaseInsensitiveContains(q) == true
                || peer.allowedIPs.contains { $0.localizedCaseInsensitiveContains(q) }
        }, status: { ($0.online, nil) })
    }
}

/// The Mac's WireGuard page: the endpoint shown, the peer open in the details, and the
/// endpoint's form.
@MainActor @Observable
public final class WireGuardModel {
    @ObservationIgnored public let store: KernelStore
    /// The endpoint by name; the first WireGuard endpoint otherwise.
    public var endpoint: String? {
        didSet {
            if endpoint != oldValue {
                selection = nil
                scope = .all
                search = ""
            }
        }
    }
    public var search = ""
    public var scope = PeerScope.all
    /// The peer open in the details, by public key.
    public var selection: String?
    public var editing = false

    public init(store: KernelStore) {
        self.store = store
    }

    public var component: ConfigSummary.Component? {
        let all = store.endpoints.filter { $0.type == EndpointKind.wireguard }
        return all.first { $0.name == endpoint } ?? all.first
    }

    public func view(stats: Stats?) -> WireGuardView? {
        // What a stopped kernel last said is not how it is.
        let runtime = store.stopped?.isStopped == true ? nil : store.runtime
        return component.map { WireGuardView(component: $0, device: store.device?.settings ?? .null, runtime: runtime, stats: stats) }
    }

    /// Reads the kernel's state again: the peers' handshakes and counters change without
    /// events.
    public func refresh() async {
        await store.loadState()
    }
}

/// An endpoint's form: every parameter in one draft, saved to the configuration
/// (`config.write`, the file's comments kept) and to this device (`device.set`), each only
/// when its part changed.
@MainActor @Observable
public final class EndpointEditor: Identifiable {
    @ObservationIgnored public let store: KernelStore
    public private(set) var isNew: Bool
    private let initial: EndpointDraft
    private var writtenEntry: JSONValue?
    public var hasInput: Bool { writtenEntry != nil || draft != initial || memberOf != originalGroups }
    public let removal: EndpointRemoval?
    private let path: String?
    public var draft: EndpointDraft
    public private(set) var original: EndpointDraft
    /// The groups of a followed configuration, and whether each takes this endpoint added
    /// here: its rules are the other device's, so this is how traffic gets to it.
    public var memberOf: [String: Bool] = [:]
    private var originalGroups: [String: Bool] = [:]
    /// The other device's, in a followed configuration: only what is this device's can be set.
    public let theirs: Bool
    /// A new Tailscale endpoint on one's own control server, asked for before the login.
    public let ownServer: Bool
    public private(set) var busy = false
    public var error: String?
    /// What a wg-quick file left out.
    public var ignored: [String] = []
    public nonisolated var id: ObjectIdentifier { ObjectIdentifier(self) }

    /// The endpoint `name` as configured and set on this device; `leftOut` is the one added
    /// here to a followed configuration that has no effect, not the other device's of that name.
    public init(store: KernelStore, endpoint name: String, leftOut: Bool = false) {
        self.store = store
        isNew = false
        ownServer = false
        path = store.configPath
        let own = store.followedFile.flatMap { FollowedFile.endpoint(name, in: $0) }
        let component = leftOut
            ? own.map { ConfigSummary.Component(name: name, type: $0["type"]?.stringValue ?? "", kind: .endpoint, value: $0) }
            : store.summary.components.first { $0.kind == .endpoint && $0.name == name }
        theirs = !leftOut && !store.editable(name)
        removal = theirs ? nil : component.map { EndpointRemoval(store: store, target: $0) }
        let type = component?.type ?? ""
        let d = EndpointDraft(
            type: type, name: name, deviceFields: DeviceShape.identityFields(type, catalog: store.catalog), entry: component?.value ?? .null,
            identity: DeviceShape.identity(name, in: store.device?.settings ?? .null))
        initial = d
        draft = d
        original = d
        if !theirs { readGroups(name) }
    }

    private func readGroups(_ name: String) {
        guard let file = store.followedFile else { return }
        memberOf = FollowedFile.memberOf(name, "members", in: file, groups: store.summary.groups)
        originalGroups = memberOf
    }

    /// A new endpoint of `type`, named after it.
    public init(store: KernelStore, new type: String, ownServer: Bool = false) {
        self.ownServer = ownServer
        self.store = store
        isNew = true
        theirs = false
        path = store.configPath
        removal = nil
        let fields = DeviceShape.identityFields(type, catalog: store.catalog)
        var d = EndpointDraft(
            type: type, name: ComponentNames.unique(ComponentNames.base(endpoint: type), taken: store.componentNames), deviceFields: fields)
        if EndpointDraft.hasPeers(type) {
            d.device["private_key"] = .string(WireGuardKey.generate())
            d.addPeer()
        }
        // As in the official apps on every system these run on; the kernel's own default is
        // the command line's.
        if type == EndpointKind.tailscale { d["accept_routes"] = .bool(true) }
        initial = d
        draft = d
        original = EndpointDraft(type: type, name: d.name, deviceFields: fields)
        readGroups(d.name)
    }

    /// Fills the draft from the text of a wg-quick file, or says in ``error`` why not. `file`
    /// is its name, when it came from one.
    public func load(text: String, file: String? = nil) {
        do {
            load(conf: try WireGuardConf.parse(text), file: file)
            error = nil
        } catch let WireGuardConf.ParseError.line(n, _) {
            error = L("%@第 %@ 行读不懂", file.map { $0 + " " } ?? "", n)
        } catch {
            self.error = L("%@不是 WireGuard 的配置", file.map { $0 + " " } ?? "")
        }
    }

    /// Fills the draft from a wg-quick file, keeping the name unless it is the default.
    public func load(conf: WireGuardConf, file: String?) {
        var name = draft.name
        if let base = file.flatMap(ComponentNames.from(file:)) { name = ComponentNames.unique(base, taken: store.componentNames) }
        draft = conf.draft(name: name, deviceFields: Array(draft.deviceFields))
        ignored = conf.ignored
    }

    public var changed: Bool { isNew || writtenEntry != nil || draft != original || memberOf != originalGroups }

    public var problem: String? {
        if ownServer, draft["control_url"]?.stringValue?.isEmpty != false { return L("要填服务器地址") }
        return draft.problem(taken: store.componentNames, isNew: isNew)
    }

    /// Saves what changed, then calls `done` with the endpoint's name.
    public func save(done: @escaping @MainActor (String) -> Void) {
        guard problem == nil, !busy else { return }
        let writesConfig = isNew || draft.entry != (writtenEntry ?? original.entry) || memberOf != originalGroups
        // Endpoints belong to the local file even when a provider supplies routing.
        Task { await run(writesConfig: writesConfig, done: done) }
    }

    func run(writesConfig: Bool, done: @escaping @MainActor (String) -> Void) async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        error = nil
        draft.name = draft.name.trimmingCharacters(in: .whitespaces)
        let name = draft.name
        do {
            if writesConfig || writtenEntry != nil {
                let v = try await store.configView()
                guard path == v.file.path else {
                    error = L("配置已切换，请重新打开表单。")
                    return
                }
                // An upsert must not replace a namesake created while the form was open.
                if isNew {
                    if let reason = draft.problem(taken: Profile.names(v.config).union(Profile.names(v.file.config)), isNew: true) {
                        error = reason
                        return
                    }
                } else if Profile.endpoints(theirs || store.followedFile == nil ? v.config : v.file.config).first(where: { Profile.name($0) == name }) != (writtenEntry ?? original.entry) {
                    error = L("端点已变更，请重新打开设置。")
                    return
                }
                if writesConfig {
                    var ops: [JSONValue] = []
                    if isNew || draft.entry != (writtenEntry ?? original.entry) {
                        ops.append(ComponentChange.op("upsert", section: "endpoints", name: name, value: draft.entry))
                    }
                    if FollowedFile.follows(v.file.config) { ops += FollowedFile.join(name, memberOf: memberOf, in: v.file.config) }
                    _ = try await store.call(
                        Methods.configWrite, WritePatch(actor: KernelStore.actor, baseGeneration: v.generation, basePath: path, patch: RuleChange.json(ops)))
                    originalGroups = memberOf
                    // A retry must only finish the device write for this exact entry.
                    writtenEntry = draft.entry
                    isNew = false
                }
            }
            let identity = draft.identity
            if identity != original.identity {
                // Writing the configuration moved the device's generation on; read it again.
                let d = try await store.call(Methods.deviceGet, Empty())
                _ = try await store.call(
                    Methods.deviceSet,
                    DeviceUpdate(baseGeneration: d.generation, changes: .object(DeviceShape.identity(name, value: identity))))
            }
            await store.loadConfig()
            original = draft
            writtenEntry = nil
            done(name)
        } catch {
            self.error = (writtenEntry == nil ? "" : L("端点已写入，本机设置未保存。")) + KernelStore.message(error)
            await store.loadConfig()
        }
    }
}

extension KernelStore {
    /// Every name the configuration uses for a node, group or endpoint.
    public var componentNames: Set<String> {
        Set(summary.components.map(\.name)).union(summary.groups).union(followedFile.map(FollowedFile.added) ?? [])
    }

    /// Whether an endpoint needs the user: a WireGuard one not working here, a Tailscale
    /// one waiting for a login or failing.
    public func needsUser(_ e: ConfigSummary.Component) -> Bool {
        switch e.type {
        case EndpointKind.wireguard:
            return !WireGuardView(component: e, device: device?.settings ?? .null, runtime: runtime, stats: nil).works
        case EndpointKind.tailscale:
            guard let s = tailscale.first(where: { $0.name == e.name }) else { return false }
            return s.state == .needsLogin || s.error != nil
        default:
            return false
        }
    }

    /// The configuration's endpoints, in its order.
    public var endpoints: [ConfigSummary.Component] {
        summary.components.filter { $0.kind == .endpoint }
    }

    /// The phone's one-step Tailscale login also writes only the local endpoint. Returns its
    /// name; without one ``actionError`` says why.
    public func addTailscale() async -> String? {
        actionError = nil
        let editor = EndpointEditor(store: self, new: EndpointKind.tailscale)
        var added: String?
        await editor.run(writesConfig: true) { added = $0 }
        if let e = editor.error { actionError = L("添加 Tailscale 失败：%@", e) }
        if added != nil { Task { await refreshTailscale() } }
        return added
    }
}
