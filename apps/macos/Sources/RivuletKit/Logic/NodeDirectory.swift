import RivuletControl

/// A reload may remove a group, or turn it into a subscription with the same tag.
package enum NodeDirectory {
    package static func resolve(_ scope: NodeScope?, groups: [String], sources: [String], provider: Bool = false) -> NodeScope {
        switch scope {
        case .all: return .all
        case .provider where provider: return .provider
        case .group(let tag), .source(let tag):
            if groups.contains(tag) { return .group(tag) }
            if sources.contains(tag) { return .source(tag) }
        case .provider, nil: break
        }
        return groups.first.map(NodeScope.group) ?? sources.first.map(NodeScope.source) ?? .all
    }

    package enum Origin: Hashable, CaseIterable {
        case any, local, subscriptions

        package var rawValue: String {
            switch self {
            case .any: L("全部来源")
            case .local: L("本地节点")
            case .subscriptions: L("订阅节点")
            }
        }
    }

    package typealias Inventory = NodeInventory

    /// An empty request means every selector to the kernel. Never send it for an empty filter result.
    package static func probeTargets(group: String?, shown: [String], filtered: Bool) -> [String]? {
        guard !shown.isEmpty else { return nil }
        if let group, !filtered { return [group] }
        return shown
    }
}

extension NodeInventory {
    @MainActor package init(_ store: KernelStore) {
        self = store.nodeInventory
    }

    package func members(from origin: NodeDirectory.Origin) -> [String] {
        switch origin {
        case .any: all
        case .local: all.filter { !imported.contains($0) }
        case .subscriptions: all.filter(imported.contains)
        }
    }
}
