import Foundation
import RivuletControl

/// A node's settings as the detail inspector shows them, from the schema: names from
/// `title`, the primary fields first, secrets marked, nested settings (`tls`) as their own
/// rows.
public struct DetailField: Equatable, Sendable, Identifiable {
    public var name: String
    public var title: String
    public var description: String
    /// The value in words; nil when it is not set.
    public var value: String?
    public var secret: Bool
    /// Names another outbound or endpoint.
    public var reference: Bool
    /// The fields of a nested settings object.
    public var children: [DetailField]
    public var id: String { name }
}

public enum NodeDetail {
    /// The node's fields: the primary ones (shown even when unset), then the others that
    /// are set.
    public static func fields(_ c: ConfigSummary.Component, catalog: Catalog) -> (primary: [DetailField], more: [DetailField]) {
        guard let spec = catalog.spec(c.type) else {
            // A type the schema does not describe: its settings as they are.
            guard case .object(let o) = c.value else { return ([], []) }
            let rows = o.keys.sorted().filter { $0 != "type" && $0 != "name" }.map { k in
                DetailField(name: k, title: k, description: "", value: text(o[k]!), secret: false, reference: false, children: [])
            }
            return ([], rows)
        }
        let primary = spec.primary.map { detail($0, in: c.value, catalog: catalog) }
        let more = spec.more.map { detail($0, in: c.value, catalog: catalog) }.filter { $0.value != nil || !$0.children.isEmpty }
        return (primary, more)
    }

    static func detail(_ f: Catalog.Field, in object: JSONValue, catalog: Catalog) -> DetailField {
        let v = object[f.name]
        let sub = catalog.subfields(f)
        if !sub.isEmpty, let v, case .object = v {
            let children = sub.map { detail($0, in: v, catalog: catalog) }.filter { $0.value != nil || !$0.children.isEmpty }
            return DetailField(
                name: f.name, title: f.title, description: f.description, value: children.isEmpty ? L("已设置") : nil,
                secret: f.secret, reference: f.reference, children: children)
        }
        return DetailField(
            name: f.name, title: f.title, description: f.description, value: v.flatMap { $0 == .null ? nil : text($0) },
            secret: f.secret, reference: f.reference, children: [])
    }

    /// A value in words: text as is, `是`/`否`, lists joined, objects as compact JSON.
    public static func text(_ v: JSONValue) -> String {
        switch v {
        case .bool(let b): return b ? L("是") : L("否")
        case .array(let a): return a.isEmpty ? L("无") : a.map(text).joined(separator: L("、"))
        case .object: return RuleText.canonical(v)
        case .null: return "—"
        default: return RuleText.text(v)
        }
    }

    /// The masked form of a secret.
    public static let mask = "••••••••"
}

extension KernelStore {
    /// The groups a tag is a member of, in group order, and whether each has it selected now.
    public func memberships(_ tag: String) -> [(group: String, selected: Bool)] {
        groups.filter { members($0).contains(tag) }.map { ($0, selected($0) == tag) }
    }

    /// An automatic group's state in a few words: `UDP hk-2 · 3 分钟前探测 · 在用`; nil for
    /// a group the user chooses.
    public func autoState(_ group: String, now: Date) -> String? {
        guard runs, let g = runtime?.groups[group], !g.manual else { return nil }
        var parts: [String] = []
        if let u = g.udp, u != g.tcp { parts.append("UDP \(u)") }
        parts.append(g.lastProbeMs.map { L("%@探测", Format.ago($0, now: now)) } ?? L("还没探测"))
        parts.append(g.inUse ? L("在用") : L("没在用"))
        return parts.joined(separator: " · ")
    }

    /// The member an automatic group carries UDP on, when not its stream member.
    public func udpMember(_ group: String) -> String? {
        guard let g = runtime?.groups[group], !g.manual, let u = g.udp, u != g.tcp else { return nil }
        return u
    }

    /// Outbounds and endpoints that are not groups, for the nodes page: nodes and
    /// endpoints first, then direct and reject.
    public var nodes: [ConfigSummary.Component] {
        var nodes: [ConfigSummary.Component] = []
        var endpoints: [ConfigSummary.Component] = []
        var direct: [ConfigSummary.Component] = []
        var block: [ConfigSummary.Component] = []
        let config = summary
        nodes.reserveCapacity(config.components.count)
        for component in config.components {
            switch config.roles[component.name] ?? .node {
            case .node: nodes.append(component)
            case .endpoint: endpoints.append(component)
            case .direct: direct.append(component)
            case .block: block.append(component)
            case .group: break
            }
        }
        nodes.append(contentsOf: endpoints)
        nodes.append(contentsOf: direct)
        nodes.append(contentsOf: block)
        return nodes
    }
}

/// Configured entries first, then missing members in their source's order.
/// A subscription can exist without a selector of the same name.
package struct NodeInventory {
    package let all: [String]
    package let imported: Set<String>

    package init(configured: [String], subscriptions: [[String]]) {
        guard !subscriptions.isEmpty else {
            all = configured
            imported = []
            return
        }
        var names = configured
        var seen = Set(configured)
        var sources = Set<String>()
        for tag in subscriptions.joined() {
            sources.insert(tag)
            if seen.insert(tag).inserted { names.append(tag) }
        }
        all = names
        imported = sources
    }
}

extension KernelStore {
    /// The provider the configuration follows as a whole, as a subscription of the nodes it
    /// brings: those no subscription of the configuration does.
    package var provider: SubscriptionStatus? {
        guard let m = managed else { return nil }
        return SubscriptionStatus(
            category: m.failure?.category, checkedMs: m.checkedAtMs, code: m.failure?.code, error: m.failure?.error,
            name: ConfigText.provider(m), nodes: UInt(providerNodes.count), params: m.failure?.params,
            skipped: [], type: .remote, updatedMs: m.updatedAtMs, userinfo: m.userinfo)
    }
    package var providerNodes: [String] { managed == nil ? [] : nodeInventory.all.filter { !nodeInventory.imported.contains($0) && (summary.roles[$0] ?? .node) == .node } }

    /// Going out directly and blocking are ways as well, but no nodes.
    /// Observe both inputs even on cache hits. Only configuration and state
    /// reads change membership. Selections and latency results never do.
    package var nodeInventory: NodeInventory {
        let subscriptions = summary.subscriptions
        _ = runtime
        if let cachedInventory { return cachedInventory }
        let index = NodeInventory(
            configured: nodes.map(\.name).filter { ![.direct, .block].contains(role($0)) }, subscriptions: subscriptions.map(members))
        cachedInventory = index
        return index
    }
}
