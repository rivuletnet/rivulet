import Foundation
import RivuletControl

/// The shared profile's layout: nodes, groups and endpoints in sections of their own, each
/// named by `name`; rules, rule sets and the final target at the top level.
public enum Profile {
    /// The component sections a rule, a group member or `detour` can name.
    public static let componentSections = ["nodes", "groups", "endpoints"]

    /// The sections a provider supplies; a managed file has none of them.
    public static let providerSections = ["nodes", "groups", "subscriptions", "rules", "final", "rule_sets", "dns"]

    /// Names that are always there without being declared.
    public static let builtins: [(name: String, role: Catalog.Role)] = [("direct", .direct), ("block", .block)]

    public static func nodes(_ c: JSONValue) -> [JSONValue] { c["nodes"]?.arrayValue ?? [] }
    public static func groups(_ c: JSONValue) -> [JSONValue] { c["groups"]?.arrayValue ?? [] }
    public static func endpoints(_ c: JSONValue) -> [JSONValue] { c["endpoints"]?.arrayValue ?? [] }
    public static func rules(_ c: JSONValue) -> [JSONValue] { c["rules"]?.arrayValue ?? [] }
    public static func final(_ c: JSONValue) -> String? { c["final"]?.stringValue }

    /// A component's name.
    public static func name(_ v: JSONValue) -> String? { v["name"]?.stringValue }

    /// A group's members by name; ``sources(_:)`` has the subscriptions it takes nodes of.
    public static func members(_ g: JSONValue) -> [String] { (g["members"]?.arrayValue ?? []).compactMap(\.stringValue) }

    /// The subscriptions a group takes nodes of, among its members and after them.
    public static func sources(_ g: JSONValue) -> [String] {
        (g["members"]?.arrayValue ?? []).compactMap { $0["subscription"]?.stringValue }
    }

    /// The `members` of a group with these names in this order. What `old` has besides names,
    /// a subscription's nodes in place, stays before the name it was before, so that a name
    /// after it never comes to stand in front of it.
    public static func members(_ names: [String], keeping old: JSONValue?, now: (String) -> String = { $0 }) -> JSONValue? {
        let old = old?.arrayValue ?? []
        var next = names.map(JSONValue.string)
        func at(_ items: some Sequence<JSONValue>, others: Bool) -> Int? {
            for item in items where others || item.stringValue != nil {
                if let i = next.firstIndex(of: item.stringValue.map { .string(now($0)) } ?? item) { return i }
            }
            return nil
        }
        for (i, item) in old.enumerated() where item.stringValue == nil {
            next.insert(item, at: at(old[(i + 1)...], others: false) ?? at(old[..<i].reversed(), others: true).map { $0 + 1 } ?? 0)
        }
        return next.isEmpty ? nil : .array(next)
    }

    /// Every name in the component sections and the node sources.
    public static func names(_ c: JSONValue) -> Set<String> {
        Set((componentSections + ["subscriptions"]).flatMap { c[$0]?.arrayValue ?? [] }.compactMap(name))
    }

    /// Whether a configuration is in the legacy layout the kernel converts when it starts
    /// (`rivulet_config::structure::legacy`): inbounds, outbounds, a route or control at the
    /// top, or components named by `tag`.
    public static func isLegacy(_ c: JSONValue) -> Bool {
        if ["inbounds", "outbounds", "route", "control"].contains(where: { c[$0] != nil }) { return true }
        let lists = [c["endpoints"], c["subscriptions"], c["dns"]?["servers"]]
        return lists.contains { $0?.arrayValue?.contains { $0["tag"] != nil } == true }
    }

    /// The group named `name`, or nil.
    public static func group(_ name: String, in c: JSONValue) -> JSONValue? {
        groups(c).first { self.name($0) == name }
    }
}
