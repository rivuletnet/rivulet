import Foundation
import RivuletControl

/// Changes to the file of a configuration that follows another device's, as patch
/// operations. The file has only what was added here: nodes, endpoints, subscriptions, and for
/// a group of the other device the members and subscriptions to add to it (`{name, members}`). The rest is the other device's and is not written here.
public enum FollowedFile {
    public static func follows(_ file: JSONValue) -> Bool { file["follow"]?.objectValue != nil }

    /// The nodes, endpoints and subscriptions added here.
    public static func added(_ file: JSONValue) -> Set<String> {
        Set((Profile.nodes(file) + Profile.endpoints(file) + (file["subscriptions"]?.arrayValue ?? [])).compactMap(Profile.name))
    }

    /// The endpoint `name` added here, as the file has it.
    static func endpoint(_ name: String, in file: JSONValue) -> JSONValue? {
        follows(file) ? Profile.endpoints(file).first { Profile.name($0) == name } : nil
    }

    /// The node `name` added here, as the file has it.
    static func node(_ name: String, in file: JSONValue) -> JSONValue? {
        follows(file) ? Profile.nodes(file).first { Profile.name($0) == name } : nil
    }

    /// The groups `name` can be in, and whether the file puts it there: those in effect, and
    /// any the other device has no more. `key` is `members` for a node or endpoint,
    /// `subscriptions` for a subscription.
    static func memberOf(_ name: String, _ key: String, in file: JSONValue, effective: JSONValue) -> [String: Bool] {
        memberOf(name, key, in: file, groups: Profile.groups(effective).compactMap(Profile.name))
    }

    static func memberOf(_ name: String, _ key: String, in file: JSONValue, groups: [String]) -> [String: Bool] {
        let chosen = Profile.groups(file).filter { (key == "subscriptions" ? Profile.sources($0) : Profile.members($0)).contains(name) }.compactMap(Profile.name)
        var out = Dictionary(groups.map { ($0, false) }) { a, _ in a }
        for g in chosen { out[g] = true }
        return out
    }

    /// Saving the subscription `value` in the place of `original`, and which groups take it.
    static func saveSource(_ value: JSONValue, original: String, takenBy: [String: Bool], in file: JSONValue) -> [JSONValue]? {
        let name = Profile.name(value) ?? ""
        return SourceEdit.replacing(original, with: value, in: file).map {
            $0 + groups(file, "subscriptions", [name], takenBy) { $0 == original ? name : $0 }
        }
    }

    /// Saving the node `value` (new, or in the place of `original`) and adding it to the
    /// groups `memberOf` names.
    static func save(_ value: JSONValue, original: String?, memberOf: [String: Bool], in file: JSONValue) -> [JSONValue] {
        let name = Profile.name(value) ?? ""
        return ComponentChange.put(value, section: "nodes", original: original, in: file)
            + groups(file, "members", [name], memberOf) { $0 == original ? name : $0 }
    }

    /// Adding the endpoint `name` to the groups `memberOf` names, and taking it out of the others.
    static func join(_ name: String, memberOf: [String: Bool], in file: JSONValue) -> [JSONValue] {
        groups(file, "members", [name], memberOf)
    }

    /// Taking out the node or subscription `name`; the kernel takes it out of the groups.
    static func remove(_ name: String, in file: JSONValue) -> [JSONValue] {
        let node = Profile.nodes(file).contains { Profile.name($0) == name }
        return [ComponentChange.op("remove", section: node ? "nodes" : "subscriptions", name: name)]
    }

    /// A new remote subscription, its nodes added to `group` or in a group of its own.
    static func addSource(_ name: String, url: String, into group: String?, createGroup: Bool = true, in file: JSONValue) -> [JSONValue] {
        var source: [String: JSONValue] = ["type": .string("remote"), "name": .string(name), "url": .string(url)]
        if !createGroup { source["create_group"] = .bool(false) }
        let wanted = group.flatMap { $0 == name ? nil : [$0: true] } ?? [:]
        return [ComponentChange.op("upsert", section: "subscriptions", name: name, value: .object(source))]
            + groups(file, "subscriptions", [name], wanted)
    }

    /// What importing nodes adds, with `group` taking them; `taken` are the names in use.
    static func addNodes(_ nodes: ImportPlan.Nodes, into group: String, taken: Set<String>, in file: JSONValue) -> [JSONValue] {
        switch nodes {
        case .source(let name, let url):
            return addSource(name, url: url, into: group, in: file)
        case .list(let list):
            var used = taken
            var names: [String] = []
            var ops: [JSONValue] = []
            for case .object(var n) in list {
                let name = ImportPlan.unique(n["name"]?.stringValue ?? "node", taken: used)
                used.insert(name)
                names.append(name)
                n["name"] = .string(name)
                ops.append(ComponentChange.op("upsert", section: "nodes", name: name, value: .object(n)))
            }
            return ops + groups(file, "members", names, [group: true])
        }
    }

    /// The operations that put `names` into the `key` of the groups `wanted` says, and take
    /// them out of those it says not. `now` is what an entry is called once the rest is applied.
    private static func groups(
        _ file: JSONValue, _ key: String, _ names: [String], _ wanted: [String: Bool], now: (String) -> String = { $0 }
    ) -> [JSONValue] {
        wanted.sorted { $0.key < $1.key }.compactMap { group, want in
            var entry = Profile.group(group, in: file)?.objectValue ?? ["name": .string(group)]
            let source = key == "subscriptions"
            func ref(_ row: JSONValue) -> String? { (source ? row["subscription"] : row)?.stringValue }
            let current = entry["members"]?.arrayValue ?? []
            var next = current.compactMap { row -> JSONValue? in
                guard let old = ref(row) else { return row }
                let name = now(old)
                if !want && names.contains(name) { return nil }
                if !source { return .string(name) }
                var value = row.objectValue ?? [:]
                value["subscription"] = .string(name)
                return .object(value)
            }
            let count = next.count
            if want {
                let kept = Set(next.compactMap(ref))
                for name in names where !kept.contains(name) {
                    next.append(source ? .object(["subscription": .string(name)]) : .string(name))
                }
            }
            guard count != current.count || next.count != count else { return nil }
            entry["members"] = next.isEmpty ? nil : .array(next)
            return ComponentChange.op("upsert", section: "groups", name: group, value: .object(entry))
        }
    }
}
