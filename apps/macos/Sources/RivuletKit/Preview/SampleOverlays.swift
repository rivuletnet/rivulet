import Foundation
import RivuletControl

/// The sample's rules changed as a kernel changes them: for a while over the configuration in
/// use, or in its file. The change is in effect, counted, told of and can be taken back.
extension SampleKernel {
    /// Answers what changes the rules in use; nil for any other method or change.
    func modify<P>(_ method: String, _ params: P) throws -> (any Sendable)? {
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        switch params {
        case let p as NewOverlay:
            guard var view = try current(p.baseGeneration), let ops = Self.ruleOps(p.patch), let rules = Self.apply(ops, to: Profile.rules(view.config)) else { return nil }
            let added = Overlay(
                actor: p.actor, createdAtMs: now, expiresAtMs: p.expiresInMs.map { now + $0 }, id: (view.overlays.map(\.id).max() ?? 3) + 1,
                note: p.note, ops: .array(ops))
            view.overlays.append(added)
            view.config = Self.with(rules, view.config)
            let generation = put(view)
            push(.overlayAdded(added))
            push(.configApplied(ConfigChange(actor: p.actor, generation: generation, source: .overlayAdded)))
            return OverlayAdded(generation: generation, id: added.id)
        case let p as RemoveOverlay:
            guard var view = try current(nil) else { return nil }
            guard let i = view.overlays.firstIndex(where: { $0.id == p.id }) else {
                throw RpcError(code: ErrorCode.notFound, message: "no overlay \(p.id)")
            }
            // A file that follows a provider has only the address: the rules are the provider's.
            // One that follows another device has none of them.
            let followed = view.file.config["follow"] == nil ? nil : lock.withLock { followedRules }
            let own = followed ?? Profile.rules(ChangeBase(view).config)
            let gone = view.overlays.remove(at: i)
            // What the others make of them, without it. The sample's first one is appended.
            let rules = view.overlays.reduce(own) { rules, overlay in
                Self.apply(overlay.ops.arrayValue ?? [], to: rules) ?? rules
            }
            view.config = Self.with(rules, view.config)
            let generation = put(view)
            push(.overlayRemoved(gone))
            push(.configApplied(ConfigChange(actor: p.actor, generation: generation, source: .overlayRemoved)))
            return Version(generation: generation)
        case let p as Rollback where p.profile == nil:
            guard var view = try current(p.baseGeneration), let past = lock.withLock({ versions[p.generation] }) else { return nil }
            (view.file, view.overlays) = (past.file, view.overlays)
            lock.withLock { _ruleNotes = past.notes }
            let rules = view.overlays.reduce(Profile.rules(view.file.config)) { rules, overlay in Self.apply(overlay.ops.arrayValue ?? [], to: rules) ?? rules }
            view.config = Self.with(rules, view.config)
            let generation = put(view)
            push(.configApplied(ConfigChange(actor: p.actor, generation: generation, source: .rollback)))
            return Version(generation: generation)
        case let p as WritePatch where p.profile == nil:
            guard var view = try current(p.baseGeneration) else { return nil }
            if let written = changeEndpoints(p, in: view) { return written }
            guard let ops = p.patch.flatMap(Self.ruleOps),
                  let file = Self.apply(ops, to: Profile.rules(view.file.config)) else { return nil }
            lock.withLock { versions[view.generation] = (view.file, _ruleNotes) }
            note(ops, on: Profile.rules(view.file.config))
            view.file.config = Self.with(file, view.file.config)
            view.overlays.removeAll { p.replacesOverlays?.contains($0.id) == true }
            let rules = view.overlays.reduce(file) { rules, overlay in Self.apply(overlay.ops.arrayValue ?? [], to: rules) ?? rules }
            view.config = Self.with(rules, view.config)
            let generation = put(view)
            push(.configApplied(ConfigChange(actor: p.actor, generation: generation, source: .write)))
            return Version(generation: generation)
        case let p as Rollback: return try p.profile.map { try goBack($0, to: p.generation, by: p.actor) }
        case let p as TailscaleLogin: return askLogin(p.name)
        default: return nil
        }
    }

    /// The configuration in use, when it is still the one the change was made on.
    private func current(_ base: UInt64?) throws -> ConfigView? {
        guard let view = response(Methods.configGet.name, as: ConfigView.self) else { return nil }
        if let base, base != view.generation { throw RpcError(code: ErrorCode.generationConflict, message: "generation conflict") }
        return view
    }

    /// Puts what is in effect now in the place of what was; returns its generation.
    func put(_ view: ConfigView) -> UInt64 {
        var view = view
        view.generation += 1
        lay(&view)
        respond(Methods.configGet.name, with: view)
        respond(Methods.overlayList.name, with: view.overlays)
        inEffect(view)
        countRules(view.config)
        return view.generation
    }

    /// The generation in effect wherever the kernel says it.
    func inEffect(_ view: ConfigView) {
        if var info = response(Methods.daemonInfo.name, as: DaemonInfo.self) {
            info.generation = view.generation
            info.overlays = view.overlays.isEmpty ? nil
                : OverlaySummary(count: UInt64(view.overlays.count), nextExpiryMs: view.overlays.compactMap(\.expiresAtMs).min())
            respond(Methods.daemonInfo.name, with: info)
        }
        if var plan = response(Methods.configPlan.name, as: Preview.self) {
            plan.baseGeneration = view.generation
            respond(Methods.configPlan.name, with: plan)
        }
        if var preview = response(Methods.routePreview.name, as: RoutePreview.self) {
            preview.baseGeneration = view.generation
            respond(Methods.routePreview.name, with: preview)
        }
    }

    /// The operations of a patch that is about rules alone.
    static func ruleOps(_ patch: String) -> [JSONValue]? {
        guard let ops = ConfigText.parse(patch)?.arrayValue, !ops.isEmpty,
              ops.allSatisfy({ $0["section"]?.stringValue == "rules" && $0["op"]?.stringValue?.contains("_rule") == true }) else { return nil }
        return ops
    }

    static func with(_ rules: [JSONValue], _ config: JSONValue) -> JSONValue {
        guard case .object(var fields) = config else { return config }
        fields["rules"] = .array(rules)
        return .object(fields)
    }

    static func find(_ ref: JSONValue?, in rules: [JSONValue]) -> Int? {
        if let name = ref?.stringValue { return rules.firstIndex { $0["name"]?.stringValue == name } }
        return ref?.intValue.flatMap { rules.indices.contains($0) ? $0 : nil }
    }

    /// Nil when an operation is about a rule there is not.
    static func apply(_ ops: [JSONValue], to rules: [JSONValue]) -> [JSONValue]? {
        var rules = rules
        func at(_ ref: JSONValue?) -> Int? { find(ref, in: rules) }
        for op in ops {
            switch op["op"]?.stringValue {
            case "insert_rule":
                guard let value = op["value"] else { return nil }
                if let before = op["before"] {
                    guard let i = at(before) else { return nil }
                    rules.insert(value, at: i)
                } else if let after = op["after"] {
                    guard let i = at(after) else { return nil }
                    rules.insert(value, at: i + 1)
                } else {
                    rules.append(value)
                }
            case "replace_rule":
                guard let i = at(op["rule"]), let value = op["value"] else { return nil }
                rules[i] = value
            case "remove_rule":
                guard let i = at(op["rule"]) else { return nil }
                rules.remove(at: i)
            case "set_rule_block": break
            default: return nil
            }
        }
        return rules
    }
}
