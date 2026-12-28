import RivuletControl

/// What a change to a configuration is made to. The user's own is changed as its file has it. A
/// provider's becomes the user's own with the change, so its file is what the provider gave: the
/// configuration in effect without what lies on top of it for a while.
struct ChangeBase {
    private(set) var config: JSONValue
    /// Whether the places of its rules are known. Only then can one be changed, or put before another.
    private(set) var rulesKnown = true

    init(_ view: ConfigView) {
        config = view.file.config
        guard ConfigPatch.present(config["managed"]) != nil, var given = view.config.objectValue else { return }
        given["managed"] = nil
        for overlay in view.overlays.reversed() {
            for op in (overlay.ops.arrayValue ?? []).reversed() { undo(op, in: &given) }
        }
        // There are some, whichever they are.
        if !rulesKnown { given["rules"] = .array([.null]) }
        config = .object(given)
    }

    /// Takes a temporary change back. What it hid is not known, only where it was: nothing can be
    /// kept in its place.
    private mutating func undo(_ op: JSONValue, in given: inout [String: JSONValue]) {
        guard let section = op["section"]?.stringValue, let kind = op["op"]?.stringValue else { return }
        if section == "rules" {
            guard rulesKnown else { return }
            var rules = given["rules"]?.arrayValue ?? []
            let at: Int? = switch kind {
            case "insert_rule", "replace_rule":
                op["value"].map(RuleText.canonical).flatMap { value in rules.firstIndex { RuleText.canonical($0) == value } }
            case "remove_rule":
                if case .number(let n)? = op["rule"], let i = Int(exactly: n), (0...rules.count).contains(i) { i } else { nil }
            default: nil
            }
            guard let at else {
                rulesKnown = false
                return
            }
            switch kind {
            case "insert_rule": rules.remove(at: at)
            case "replace_rule": rules[at] = .null
            default: rules.insert(.null, at: at)
            }
            given["rules"] = .array(rules)
        } else if let name = (op["to"] ?? op["name"])?.stringValue {
            guard let list = given[section]?.arrayValue else { return }
            given[section] = .array(list.filter { Profile.name($0) != name })
        } else {
            given[section] = nil
        }
    }
}
