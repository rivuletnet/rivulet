import Foundation
import RivuletControl

/// The sample's configurations as a kernel keeps them: each with its own content, switched,
/// made, renamed and deleted.
extension SampleKernel {
    private static let own = [Methods.configGet.name, Methods.managedStatus.name, Methods.configPlan.name, Methods.configHistory.name]

    /// Answers about its configurations from now on as a kernel does; with `none`, those of a
    /// phone that has none yet.
    public func showProfiles(none: Bool = false) {
        guard let view = response(Methods.configGet.name, as: ConfigView.self), case .object(var other) = view.config else { return }
        let node: JSONValue = .object([
            "name": .string("HK 03"), "type": .string("socks"), "server": .string("hk.example.com"), "server_port": .number(1080),
        ])
        other["nodes"] = .array(Array(Profile.nodes(view.config).dropLast(2)) + [node])
        other["rules"] = .array(Array(Profile.rules(view.config).dropLast(3)))
        keep(.object(other), as: "测试", generation: 12, beside: view)
        keep(.object(other), as: "机场A", generation: 31, from: "https://sub.example.com/clash", beside: view)
        var list = response(Methods.profileList.name, as: [ProfileInfo].self) ?? []
        if none { list = [] }
        lock.withLock {
            changesProfiles = true
            responses[Methods.profileList.name] = list
        }
    }

    /// What is asked about the configuration `name` once it is not in use.
    private func keep(_ config: JSONValue, as name: String, generation: UInt64, from url: String? = nil, beside view: ConfigView) {
        let file: JSONValue = url.map { .object(["managed": .object(["url": .string($0)])]) } ?? config
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
        let text = (try? encoder.encode(file)).map { String(decoding: $0, as: UTF8.self) } ?? ""
        respond(Methods.configGet.name, for: name, with: ConfigView(
            config: config, file: FileLayer(config: file, fromFile: true, path: "/tmp/\(name).jsonc", profile: name, text: text),
            generation: generation, overlays: [], subscriptions: view.subscriptions))
        respond("text", for: name, with: text)
        respond(Methods.configHistory.name, for: name, with: Self.versions(of: name, upTo: generation, from: url))
        var plan = response(Methods.configPlan.name, as: Preview.self)
        plan?.baseGeneration = generation
        plan?.findings = []
        respond(Methods.configPlan.name, for: name, with: plan)
        guard let url else {
            // Null, and not what is known of the one in use.
            return respond(Methods.managedStatus.name, for: name, with: ManagedStatus?.none as any Sendable)
        }
        var managed = Self.managed(now: Date())
        managed.name = name
        managed.source = url
        managed.failure = nil
        respond(Methods.managedStatus.name, for: name, with: managed)
    }

    /// The versions of a configuration, the last of them `generation`.
    private static func versions(of name: String, upTo generation: UInt64, from url: String?) -> [HistoryEntry] {
        let now = UInt64(Date().timeIntervalSince1970 * 1000), hour: UInt64 = 3_600_000
        func entry(_ back: UInt64, _ hours: UInt64, _ source: HistorySource, _ change: HistoryVerb, _ kind: HistoryKind, _ names: [String]) -> HistoryEntry? {
            guard generation > back else { return nil }
            let changes = HistoryChanges(
                controlChanged: false, dnsRulesChanged: false, dnsSettingsChanged: false,
                items: [HistoryChange(change: change, count: UInt64(names.count), kind: kind, names: names)],
                latencyTestChanged: false, routeRulesChanged: false, routeSettingsChanged: false, rulesMoved: false, subscriptionsChanged: false)
            return HistoryEntry(actor: source == .write ? "macOS App" : nil, appliedAtMs: now - hours * hour, changes: changes, generation: generation - back, profile: name, source: source)
        }
        let update: HistorySource = url == nil ? .write : .managedUpdate
        return [
            entry(6, 240, .write, .added, .node, ["HK 03"]), entry(3, 75, update, .modified, .group, ["proxy"]),
            entry(0, 26, update, .added, .node, ["HK 03", "JP 01"]),
        ].compactMap { $0 }
    }

    /// Its file is as it was at the version `id`, which is a version of its own.
    func goBack(_ name: String, to id: UInt64, by actor: String?) throws -> Version {
        let used = response(Methods.profileList.name, as: [ProfileInfo].self)?.contains { $0.name == name && $0.current } == true
        let key = used ? "" : "@\(name)"
        guard var view = response(Methods.configGet.name + key, as: ConfigView.self),
              var versions = response(Methods.configHistory.name + key, as: [HistoryEntry].self),
              let past = versions.first(where: { $0.generation == id }) else { throw RpcError(code: ErrorCode.notFound, message: "generation \(id)") }
        versions.append(HistoryEntry(
            actor: actor, appliedAtMs: UInt64(Date().timeIntervalSince1970 * 1000), changes: past.changes,
            generation: (versions.last?.generation ?? 0) + 1, profile: name, restored: id, source: .rollback))
        respond(Methods.configHistory.name + key, with: versions)
        if used {
            let generation = put(view)
            push(.configApplied(ConfigChange(actor: actor, generation: generation, source: .rollback)))
            return Version(generation: generation)
        }
        view.generation += 1
        respond(Methods.configGet.name + key, with: view)
        push(.profileListChanged(Empty()))
        return Version(generation: view.generation)
    }

    /// The versions there are of the configuration in use are those of `name`.
    func ownVersions(_ name: String) {
        guard let versions = response(Methods.configHistory.name, as: [HistoryEntry].self) else { return }
        respond(Methods.configHistory.name, with: versions.map { entry in
            var entry = entry
            entry.profile = name
            return entry
        })
    }

    /// What is asked about a configuration that was deleted is not answered with the one in
    /// use; the lock is held.
    func gone<P>(_ params: P) -> RpcError? {
        guard changesProfiles, let name = Self.profile(params),
              (responses[Methods.profileList.name] as? [ProfileInfo])?.contains(where: { $0.name == name }) == false else { return nil }
        return RpcError(code: ErrorCode.notFound, message: "no configuration '\(name)'")
    }

    /// What `name` follows is its own from now on; the lock is held.
    func ownProfile(_ name: String?) {
        guard var list = responses[Methods.profileList.name] as? [ProfileInfo],
              let i = list.firstIndex(where: { name.map($0.name.elementsEqual) ?? $0.current }) else { return }
        (list[i].provider, list[i].source) = (list[i].source ?? list[i].provider, nil)
        list[i].updatedAtMs = nil
        list[i].modifiedAtMs = UInt64(Date().timeIntervalSince1970 * 1000)
        responses[Methods.profileList.name] = list
        let key = Methods.configGet.name + (name.map { "@\($0)" } ?? "")
        guard var view = responses[key] as? ConfigView else { return }
        view.file.config = ChangeBase(view).config
        responses[key] = view
    }

    /// `name`, the one in use without it, follows its provider again.
    func handBackProfile(_ name: String?) {
        guard var list = responses[Methods.profileList.name] as? [ProfileInfo],
              let i = list.firstIndex(where: { name.map($0.name.elementsEqual) ?? $0.current }) else { return }
        (list[i].source, list[i].provider) = (list[i].provider, nil)
        responses[Methods.profileList.name] = list
    }

    /// Answers what is about the configurations there are; nil for any other method.
    func profile<P>(_ method: String, _ params: P) throws -> (any Sendable)? {
        var list = response(Methods.profileList.name, as: [ProfileInfo].self) ?? []
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        func at(_ name: String) throws -> Int {
            guard let i = list.firstIndex(where: { $0.name == name }) else { throw RpcError(code: ErrorCode.notFound, message: "no configuration '\(name)'") }
            return i
        }
        func done() {
            respond(Methods.profileList.name, with: list)
            push(.profileListChanged(Empty()))
        }
        switch params {
        case let p as NewProfile:
            let from = p.from.flatMap { response("\(Methods.configGet.name)@\($0)", as: ConfigView.self) }
            guard let view = from ?? response(Methods.configGet.name, as: ConfigView.self) else { return nil }
            if let url = p.url, let i = list.firstIndex(where: { $0.source == url }) {
                (list[i].updatedAtMs, list[i].checkedAtMs) = (now, now)
                done()
                if p.select == true { try change(to: list[i].name) }
                return CreatedProfile(existing: true, name: list[i].name)
            }
            let name = p.name ?? "示例机场"
            if list.contains(where: { $0.name == name }) { throw RpcError(code: ErrorCode.invalidConfig, message: "there is a configuration '\(name)'") }
            list.append(ProfileInfo(current: false, modifiedAtMs: now, name: name, source: p.url, updatedAtMs: p.url.map { _ in now }))
            keep(p.config.flatMap(ConfigText.parse) ?? view.config, as: name, generation: 1, from: p.url, beside: view)
            done()
            if p.select == true { try change(to: name) }
            return CreatedProfile(name: name)
        case let p as ProfileSelection:
            _ = try at(p.name)
            try change(to: p.name)
            return Version(generation: 53)
        case let p as RenameProfile:
            let i = try at(p.name)
            if list.contains(where: { $0.name == p.newName }) { throw RpcError(code: ErrorCode.invalidConfig, message: "there is a configuration '\(p.newName)'") }
            list[i].name = p.newName
            lock.withLock {
                for method in Self.own + ["text"] { responses["\(method)@\(p.newName)"] = responses.removeValue(forKey: "\(method)@\(p.name)") }
            }
            if list[i].current { called(p.newName) }
            done()
            return Empty()
        case let p as Takeover:
            lock.withLock { ownProfile(p.profile) }
            return Version(generation: 53)
        case let p as ProfileName where method == Methods.profileDelete.name:
            list.remove(at: try at(p.name))
            lock.withLock { for method in Self.own + ["text"] { responses["\(method)@\(p.name)"] = nil } }
            done()
            return Empty()
        case let p as ProfileName where method == Methods.profileRead.name:
            return response("text@\(p.name)", as: String.self) ?? ""
        default: return nil
        }
    }

    /// Puts `name` to use: what was asked about it is what is asked without a name now.
    private func change(to name: String) throws {
        guard var list = response(Methods.profileList.name, as: [ProfileInfo].self), list.first(where: { $0.current })?.name != name else { return }
        lock.withLock {
            let old = list.first { $0.current }?.name
            for method in Self.own {
                let kept = responses.removeValue(forKey: "\(method)@\(name)")
                if let old { responses["\(method)@\(old)"] = responses[method] }
                responses[method] = kept
            }
            if let old, let view = responses["\(Methods.configGet.name)@\(old)"] as? ConfigView { responses["text@\(old)"] = view.file.text }
        }
        for i in list.indices { list[i].current = list[i].name == name }
        respond(Methods.profileList.name, with: list)
        called(name)
        let view = response(Methods.configGet.name, as: ConfigView.self)
        view.map(inEffect)
        push(.profileChanged(ProfileName(name: name)))
        push(.configApplied(ConfigChange(generation: view?.generation ?? 53)))
    }

    /// The configuration in use goes by `name`.
    private func called(_ name: String) {
        if var info = response(Methods.daemonInfo.name, as: DaemonInfo.self) {
            info.profile?.name = name
            respond(Methods.daemonInfo.name, with: info)
        }
        if var view = response(Methods.configGet.name, as: ConfigView.self) {
            view.file.profile = name
            respond(Methods.configGet.name, with: view)
        }
        ownVersions(name)
    }
}
