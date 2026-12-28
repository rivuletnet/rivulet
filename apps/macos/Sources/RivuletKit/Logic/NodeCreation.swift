import Foundation
import RivuletControl

/// Protocol-specific fields stay in the draft only. Only the active type is planned
/// or written, and a protocol switch never resets the chosen groups.
package struct NodeCreation {
    package private(set) var initial: ComponentEditing
    package var edit: ComponentEditing
    private var values: [String: [String: JSONValue]] = [:]
    private var suggested: String?

    package init(_ initial: ComponentEditing, taken: Set<String>) {
        self.initial = initial
        edit = initial
        if initial.name == NodesModel.uniqueTag(initial.type, taken: taken) { suggested = initial.name }
    }

    package var dirty: Bool { initial.value != edit.value || initial.memberOf != edit.memberOf }

    package mutating func select(_ spec: Catalog.TypeSpec, catalog: Catalog, taken: Set<String>) {
        guard spec.role == .node, spec.type != edit.type else { return }
        values[edit.type] = edit.value
        let name: String
        if edit.name == suggested {
            name = NodesModel.uniqueTag(spec.type, taken: taken)
            suggested = name
        } else {
            name = edit.name
            suggested = nil
        }
        var next = values[spec.type] ?? catalog.newComponent(spec, name: name)
        if values[spec.type] == nil {
            for field in spec.primary + spec.more where field.name != "type" {
                if let existing = edit.value[field.name] { next[field.name] = existing }
            }
        }
        next["name"] = .string(name)
        edit.value = next
    }

    package mutating func replace(with node: [String: JSONValue]) {
        values.removeAll()
        suggested = nil
        edit.value = node
    }
}

extension NodesModel {
    /// Use only the kernel's text parser. A subscription address is never fetched here.
    package func singleNode(_ text: String) async throws -> [String: JSONValue] {
        let input = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !input.isEmpty else { throw NodeInputError.empty }
        let parsed = try await store.connection.call(Methods.subscriptionParse, SubscriptionParse(text: input))
        guard parsed.nodes.count <= 1 else { throw NodeInputError.multiple }
        guard parsed.skipped.isEmpty, case .object(var node)? = parsed.nodes.first,
              let type = node["type"]?.stringValue, catalog.spec(type)?.role == .node else {
            throw NodeInputError.invalid
        }
        let name = node["name"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        node["name"] = .string(Self.uniqueTag(name.isEmpty ? type : name, taken: tags))
        return node
    }

    package enum NodeInputError: Error {
        case empty, invalid, multiple

        package var message: String {
            switch self {
            case .empty: "剪贴板里没有文本"
            case .invalid: "未识别出单个节点，请检查分享链接"
            case .multiple: "包含多个节点，请在「配置」中批量导入"
            }
        }
    }
}
