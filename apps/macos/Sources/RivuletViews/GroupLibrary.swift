import RivuletControl
import RivuletKit

package struct LibraryFilter: Hashable {
    package enum Scope: Hashable {
        case local, groups, builtins, subscription(String)

        package var title: String {
            switch self {
            case .local: L("本地节点")
            case .groups: L("其他组")
            case .builtins: L("内置出口")
            case .subscription(let source): source
            }
        }
    }

    package var scope: Scope?
    package var query: String

    package init(scope: Scope? = nil, query: String = "") {
        self.scope = scope
        self.query = query
    }
}

/// Keep the candidates independent of the selection. A click must never move the
/// next row under the pointer, even when a subscription is added to the group.
package struct LibraryIndex {
    package struct Entry: Identifiable {
        package let id: String
        package let name: String
        package let detail: String
        package let searchDetail: String
    }

    package struct Section: Identifiable {
        package let id: LibraryFilter.Scope
        package let entries: [Entry]
    }

    package private(set) var sections: [Section] = []
    package private(set) var names: [String: [String]] = [:]

    package init() {}

    @MainActor package init(_ model: NodesModel, draft: GroupRevision) {
        let store = model.store
        let sources = model.effective["subscriptions"]?.arrayValue ?? []
        let subscriptions = sources.compactMap(Profile.name)
        // A subscription may also export one addressable selector. Its name is
        // a member reference, separate from including its individual nodes.
        let selectors = sources.filter { $0["create_group"] != .bool(false) }.compactMap(Profile.name)
        let selectorNames = Set(selectors)
        let imported = Set(subscriptions.flatMap(store.members))
        let excluded = draft.excluded(in: model.effective)
        func entries(_ tags: [String], source: String? = nil) -> [Entry] {
            tags.compactMap { tag in
                guard !excluded.contains(tag) else { return nil }
                let name = source.map { NodeName.short(tag, source: $0) } ?? Labels.outbound(tag)
                let detail = selectorNames.contains(tag) ? L("订阅组") : NodePresentation.subtitle(tag, in: store)
                let protocolName = detail.range(of: " · ").map { String(detail[..<$0.lowerBound]) } ?? detail
                return Entry(id: tag, name: name, detail: detail, searchDetail: protocolName)
            }
        }
        let components = store.nodes.filter { !imported.contains($0.name) }
        let builtins = entries(components.filter { $0.builtin || store.role($0.name) == .direct || store.role($0.name) == .block }.map(\.name))
        let reserved = Set(builtins.map(\.id))
        let local = entries(components.map(\.name).filter { !reserved.contains($0) })
        let groups = entries(model.groupTags.filter { !selectorNames.contains($0) } + selectors)
        if !groups.isEmpty { sections.append(Section(id: .groups, entries: groups)) }
        if !local.isEmpty { sections.append(Section(id: .local, entries: local)) }
        for source in subscriptions {
            let nodes = entries(store.members(source), source: source)
            names[source] = nodes.map(\.name)
            sections.append(Section(id: .subscription(source), entries: nodes))
        }
        if !builtins.isEmpty { sections.append(Section(id: .builtins, entries: builtins)) }
    }

    package func matches(_ filter: LibraryFilter) -> [Section] {
        let text = filter.query.trimmingCharacters(in: .whitespacesAndNewlines)
        return sections.compactMap { section in
            var rows = section.entries
            if let scope = filter.scope, scope != section.id {
                guard case .subscription(let source) = scope, section.id == .groups else { return nil }
                rows = rows.filter { $0.id == source }
                guard !rows.isEmpty else { return nil }
            }
            if !text.isEmpty {
                rows = rows.filter {
                    $0.id.localizedCaseInsensitiveContains(text) || $0.searchDetail.localizedCaseInsensitiveContains(text)
                }
                if rows.isEmpty { return nil }
            }
            return Section(id: section.id, entries: rows)
        }
    }

    /// Puts names of one section into the draft or takes them out; says why it cannot.
    package func choose(_ picked: [String], in scope: LibraryFilter.Scope, selected: Bool, draft: inout GroupRevision) -> String? {
        guard case .subscription(let source) = scope else {
            draft.setMembers(picked, selected: selected)
            return nil
        }
        let names = names
        do {
            try draft.setNodes(picked, of: source, selected: selected) { names[$0] ?? [] }
            return nil
        } catch GroupPick.SelectionError.sharedName {
            return L("另一个订阅有同名节点，这次选择会影响它。")
        } catch {
            return L("与本组订阅筛选冲突，请先调整筛选规则。")
        }
    }
}

extension GroupRevision {
    /// The nodes each source gives the group. One pass per source for totals and marks.
    @MainActor package func included(in store: KernelStore) -> [GroupSource.ID: [String]] {
        included { source in store.members(source).map { NodeName.short($0, source: source) } }
    }
}

extension [GroupSource.ID: [String]] {
    /// What a group takes of a subscription, wherever it stands.
    package func taken(of name: String) -> Set<String> {
        Set(filter { $0.key.name == name }.flatMap(\.value))
    }
}

extension GroupKind {
    package var strategyName: String {
        switch self {
        case .selector: L("手动选择")
        case .urltest: L("延迟优选")
        case .fallback: L("故障转移")
        case .unknown(let name): name
        }
    }
}
