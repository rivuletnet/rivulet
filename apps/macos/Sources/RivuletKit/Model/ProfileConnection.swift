import Foundation
import RivuletControl
import Synchronization

/// The calls of a store about configurations, which go to the kernel or to what answers for
/// it while none runs (``KernelStore/call(_:_:timeout:)``).
final class ConfigurationCalls: KernelConnection {
    let store: KernelStore

    init(_ store: KernelStore) { self.store = store }

    /// The events are the kernel's, which the store hears itself.
    var signals: AsyncStream<KernelSignal> { AsyncStream { $0.finish() } }
    func start() async {}
    func stop() async {}
    func subscribe(_ kinds: Set<EventKind>) async {}

    func call<P, R>(_ method: RPCMethod<P, R>, _ params: P) async throws -> R {
        try await store.call(method, params)
    }

    func call<P, R>(_ method: RPCMethod<P, R>, _ params: P, timeout: Duration) async throws -> R {
        try await store.call(method, params, timeout: timeout)
    }
}

/// The kernel for one configuration that is not in use: what can be asked of such a one goes
/// out with its name, and what is only about the one in use does not go out at all. So a
/// model given this instead of the kernel's connection cannot touch the wrong configuration.
final class ProfileConnection: KernelConnection {
    let name: String
    private let base: any KernelConnection
    /// Why nothing is asked any more: the name is not that configuration's now.
    private let ended = Mutex<String?>(nil)

    init(_ base: any KernelConnection, name: String) {
        self.base = base
        self.name = name
    }

    func end(_ reason: String?) { ended.withLock { $0 = reason } }

    /// What does not name a configuration and is no configuration's.
    private static let general: Set<String> = [
        Methods.configImport.name, Methods.configSchema.name, Methods.deviceGet.name, Methods.subscriptionParse.name,
    ]

    private func named<P>(_ method: String, _ params: P) throws -> P {
        if let reason = ended.withLock({ $0 }) { throw RpcError(code: ErrorCode.notFound, message: reason) }
        if var query = params as? any NamesProfile {
            query.profile = name
            if let query = query as? P { return query }
        }
        guard Self.general.contains(method) else {
            throw RpcError(code: ErrorCode.unsupported, message: "\(method) is about the configuration in use")
        }
        return params
    }

    /// The events are the kernel's, which the store of the one in use hears.
    var signals: AsyncStream<KernelSignal> { AsyncStream { $0.finish() } }
    func start() async {}
    func stop() async {}
    func subscribe(_ kinds: Set<EventKind>) async {}

    func call<P, R>(_ method: RPCMethod<P, R>, _ params: P) async throws -> R {
        try await base.call(method, named(method.name, params))
    }

    func call<P, R>(_ method: RPCMethod<P, R>, _ params: P, timeout: Duration) async throws -> R {
        try await base.call(method, named(method.name, params), timeout: timeout)
    }
}

/// Parameters that say which configuration they are about.
private protocol NamesProfile {
    var profile: String? { get set }
}

extension ConfigQuery: NamesProfile {}
extension Rollback: NamesProfile {}
extension ProfileQuery: NamesProfile {}
extension PlanRequest: NamesProfile {}
extension WritePatch: NamesProfile {}
extension Takeover: NamesProfile {}
extension HandBack: NamesProfile {}
extension SubscriptionUpdate: NamesProfile {}

extension RuntimeState {
    /// What a configuration that does not run has of it: its groups with their members, and
    /// the nodes of its subscriptions; of the one the kernel starts with also what it goes on
    /// with then, as `state.get` says while none runs. Nothing is tested or in use.
    init(of config: JSONValue, subscriptions: [String: [SubscriptionNode]]?, kept: RuntimeState? = nil) {
        let nodesOf = (subscriptions ?? [:]).mapValues { $0.map(\.name) }
        func taken(_ source: String, _ filter: JSONValue) -> [String] {
            let nodes = nodesOf[source] ?? []
            let passing = GroupFilter.passing(
                nodes.map { NodeName.short($0, source: source) },
                include: filter["include"]?.stringValue ?? "", exclude: filter["exclude"]?.stringValue ?? "")
            let names = Set(passing ?? [])
            let kept = nodes.filter { names.contains(NodeName.short($0, source: source)) }
            if kept.isEmpty { return ["block"] }
            return filter["sort"]?.stringValue == "name" ? kept.sorted() : kept
        }
        var groups: [String: GroupStatus] = [:]
        for group in Profile.groups(config) {
            guard let name = Profile.name(group) else { continue }
            var members: [String] = []
            for member in group["members"]?.arrayValue ?? [] {
                if let name = member.stringValue { members.append(name) }
                else if let source = member["subscription"]?.stringValue { members += taken(source, member) }
            }
            var seen = Set<String>()
            members.removeAll { !seen.insert($0).inserted }
            let kind = GroupKind(rawValue: group["type"]?.stringValue ?? "selector")
            groups[name] = GroupStatus(inUse: false, kind: kind, manual: kind == .selector, members: members)
        }
        for source in config["subscriptions"]?.arrayValue ?? [] where source["create_group"] != .bool(false) {
            guard let name = Profile.name(source), groups[name] == nil else { continue }
            groups[name] = GroupStatus(inUse: false, kind: .selector, manual: true, members: nodesOf[name] ?? [])
        }
        // Read at another moment than the configuration.
        let chosen = (kept?.selectors ?? [:]).filter { groups[$0.key]?.members.contains($0.value) == true }
        for (group, member) in chosen { groups[group]?.tcp = member }
        self.init(components: [], groups: groups, mode: kept?.mode ?? "rule", selectors: chosen, subscriptions: subscriptions)
    }
}
