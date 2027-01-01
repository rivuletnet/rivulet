import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletViews

/// Changes as patch operations, the import's placement of converted sections, and the
/// flows of a configuration that follows its provider: preview, import, change for the first time.
@MainActor @Suite struct ImportTests {
    let catalog = Catalog(schema: SampleKernel.schema)

    func decode(_ text: String) throws -> JSONValue {
        try JSONDecoder().decode(JSONValue.self, from: Data(text.utf8))
    }

    func op(_ fields: [String: JSONValue]) -> JSONValue { .object(fields) }

    /// The cases that every client keeps to.
    @Test func whatIsMeantAsAnAddressIsOneOrSaysWhatItLacks() throws {
        struct File: Decodable {
            struct Case: Decodable { let text: String, address: String?, problem: String?, broken: String? }
            let cases: [Case]
        }
        let file = ConclusionsFixtureTests.root.appendingPathComponent("apps/cases/addresses.json")
        let cases = try JSONDecoder().decode(File.self, from: Data(contentsOf: file)).cases
        #expect(!cases.isEmpty)
        for c in cases {
            #expect(WebAddress.complete(c.text) == c.address, "\(c.text)")
            #expect(WebAddress.broken(c.text) == c.broken, "\(c.text)")
            if c.address != nil || c.problem != nil { #expect(WebAddress.problem(c.text) == c.problem, "\(c.text)") }
        }
    }

    /// While one is typed there is nothing to say of it yet.
    @Test func anAddressOnlyBegunIsNoProblem() {
        for begun in ["", "ht", "https:", "https://"] { #expect(WebAddress.problem(begun) == nil) }
        #expect(WebAddress.problem("asdf") == TextTable.text(.reason, "import.invalid_url"))
        #expect(WebAddress.broken("https://") == "https:// 后面缺域名")
    }

    @Test func aRuleSetTakesAnAddressWithoutItsStart() {
        var set = RuleSetDraft()
        (set.name, set.url) = ("a", "example.com/a.srs")
        #expect(set.problem == nil && set.value["url"]?.stringValue == "https://example.com/a.srs")
        set.url = "https://user:secret@example.com/a.srs"
        #expect(set.problem == "地址里不能带用户名和密码")
    }

    @Test func patchOperationsAddressWhatChanged() {
        let node: JSONValue = .object(["type": .string("naive"), "name": .string("a")])
        let source: JSONValue = .object(["type": .string("remote"), "name": .string("s"), "url": .string("https://x")])
        let from: JSONValue = .object([
            "endpoints": .array([]),
            "nodes": .array([node, .object(["type": .string("direct"), "name": .string("old")])]),
            "subscriptions": .array([source]),
            "final": .string("a"),
            "dns": .object(["servers": .array([])]),
        ])
        // Nothing changed, nothing to write.
        #expect(ConfigPatch.ops(from: from, to: from).isEmpty)
        // One source's steps: only that source.
        var cleaned = from.objectValue!
        let processed: JSONValue = .object([
            "type": .string("remote"), "name": .string("s"), "url": .string("https://x"),
            "process": .array([.object(["dedupe": .bool(true)])]),
        ])
        cleaned["subscriptions"] = .array([processed])
        #expect(
            ConfigPatch.ops(from: from, to: .object(cleaned)) == [
                op(["op": .string("upsert"), "section": .string("subscriptions"), "name": .string("s"), "value": processed])
            ])
        // Sections replaced: removals first, then what is new or changed; a section that
        // goes is removed.
        var next = from.objectValue!
        let b: JSONValue = .object(["type": .string("naive"), "name": .string("b")])
        let g: JSONValue = .object(["name": .string("g"), "members": .array([.string("b")])])
        next["nodes"] = .array([node, b])
        next["groups"] = .array([g])
        next["subscriptions"] = nil
        next["dns"] = nil
        next["final"] = .string("g")
        #expect(
            ConfigPatch.ops(from: from, to: .object(next)) == [
                op(["op": .string("remove"), "section": .string("nodes"), "name": .string("old")]),
                op(["op": .string("upsert"), "section": .string("nodes"), "name": .string("b"), "value": b]),
                op(["op": .string("upsert"), "section": .string("groups"), "name": .string("g"), "value": g]),
                op(["op": .string("remove"), "section": .string("subscriptions"), "name": .string("s")]),
                op(["op": .string("set"), "section": .string("final"), "value": .string("g")]),
                op(["op": .string("remove_section"), "section": .string("dns")]),
            ])
    }

    @Test func switchingToAProviderReplacesTheLocalSections() {
        let from: JSONValue = .object(["endpoints": .array([]), "nodes": .array([]), "final": .string("direct")])
        let next: JSONValue = .object(["endpoints": .array([]), "managed": .object(["url": .string("https://example.com/p")])])
        #expect(
            ConfigPatch.ops(from: from, to: next) == [
                op([
                    "op": .string("set_managed"), "value": .object(["url": .string("https://example.com/p")]),
                    "replace_sections": .bool(true),
                ])
            ])
    }

    @Test func countsAndNodesOnly() {
        let c = ImportPlan.counts(SampleKernel.importPreview, catalog: catalog)
        #expect(c == ImportPlan.Counts(nodes: 7, groups: 2, sources: 0, rules: 48, skipped: 3))
        #expect(!ImportPlan.nodesOnly(c))
        #expect(ImportPlan.nodesOnly(ImportPlan.Counts(nodes: 3)))
        #expect(ImportPlan.skippedLines(SampleKernel.importPreview).count == 3)
    }

    @Test func theLegacyLayoutIsRecognised() {
        func legacy(_ text: String) -> Bool { Profile.isLegacy(ConfigText.parse(text)!) }
        #expect(legacy(#"{"outbounds": []}"#) && legacy(#"{"route": {}}"#) && legacy(#"{"control": {}}"#))
        #expect(legacy(#"{"endpoints": [{"type": "tailscale", "tag": "ts"}]}"#))
        #expect(legacy(#"{"dns": {"servers": [{"tag": "d", "address": "1.1.1.1"}]}}"#))
        #expect(!legacy(#"{"nodes": [], "endpoints": [{"type": "tailscale", "name": "ts"}], "final": "direct"}"#))
        #expect(!legacy(#"{"dns": {"servers": [{"name": "d"}]}}"#))
    }

    @Test func aConvertedConfigurationKeepsThisDevicesOwnSettings() throws {
        let file: JSONValue = .object([
            "endpoints": .array([]), "latency_test": .object([:]), "managed": .object(["url": .string("https://x")]),
            "nodes": .array([.object(["name": .string("old")])]), "follow": .object([:]),
        ])
        let fragment = SampleKernel.importPreview.fragment
        let next = try decode(ImportPlan.profile(fragment, beside: file))
        #expect(next["managed"] == nil && next["follow"] == nil && next["subscriptions"] == nil)
        #expect(next["endpoints"] == .array([]) && next["latency_test"] == .object([:]))
        #expect(next["nodes"]?.arrayValue?.count == fragment.nodes.count)
        #expect(next["groups"]?.arrayValue?.count == 2)
        #expect(next["rules"]?.arrayValue?.count == 48 && next["final"] == .string("Proxy"))
    }

    /// Its file says only whom it follows and what was added here.
    @Test func aFollowedConfigurationIsShownAndGivenAwayWhole() async throws {
        let kernel = SampleKernel()
        kernel.showFollow(.current)
        let view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        try #require(view.file.config["follow"] != nil && view.file.config["rules"] == nil)
        let data = Data(ImportPlan.standalone(view.config).utf8)
        let given = try JSONDecoder().decode(JSONValue.self, from: data)
        #expect(given["follow"] == nil)
        #expect(given["rules"] == view.config["rules"] && given["rules"] != nil)
        #expect(given["nodes"] == view.config["nodes"] && given["nodes"] != nil)

        let store = KernelStore(connection: kernel)
        let model = ConfigModel(store: store)
        await model.load()
        #expect(model.followedText == ImportPlan.standalone(view.config))
        // How old it is comes from what was received, not from that file.
        let profile = try #require(model.profiles.first { $0.current })
        let status = try #require(kernel.response(Methods.followStatus.name, as: FollowStatus.self))
        let version = try #require(status.version)
        let now = Date(timeIntervalSince1970: Double(version.modifiedAtMs ?? version.receivedAtMs) / 1000 + 3 * 3600)
        #expect(ProfileWords.detail(profile, follow: status, now: now) { _ in "跟随" } == "跟随 · 3 小时前")
        #expect(ProfileWords.detail(profile, now: now) { _ in "跟随" } == "跟随")
    }

    @Test func blankProfileKeepsOnlyEndpointsAndGoesDirect() throws {
        let file: JSONValue = .object([
            "endpoints": .array([.object(["name": .string("ts"), "type": .string("tailscale")])]),
            "nodes": .array([.object(["name": .string("a"), "type": .string("socks"), "server": .string("h:1080")])]),
            "final": .string("a"),
        ])
        let text = ImportPlan.blankProfile(from: file)
        let blank = try decode(text)
        #expect(blank == .object(["endpoints": file["endpoints"]!, "final": .string("direct")]))
    }

    @Test func nodesGoIntoAGroupWithPrivateAddressesDirect() {
        let base: JSONValue = .object([
            "groups": .array([.object(["name": .string("proxy"), "members": .array([])])])
        ])
        // A source, into its own group.
        let a = ImportPlan.addNodes(
            base, nodes: .source(name: "airport", url: "https://sub.airport.example/s"), group: "airport", catalog: catalog)
        #expect(a["subscriptions"]?.arrayValue?.first?["name"] == .string("airport"))
        #expect(a["final"] == .string("airport"))
        let first = a["rules"]?.arrayValue?.first
        #expect(first?["ip_is_private"] == .bool(true) && first?["to"] == .string("direct"))
        #expect(a["nodes"] == nil, "direct is built in")
        // A source into an existing group: the group takes it.
        let b = ImportPlan.addNodes(base, nodes: .source(name: "airport", url: "https://x"), group: "proxy", catalog: catalog)
        let proxy = b["groups"]?.arrayValue?.first { $0["name"] == .string("proxy") }
        #expect(proxy.map(Profile.sources) == ["airport"])
        // Nodes from text, into a new group; a taken name gets a suffix.
        let nodes: [JSONValue] = [.object(["type": .string("naive"), "name": .string("proxy")])]
        let c = ImportPlan.addNodes(base, nodes: .list(nodes), group: "节点", catalog: catalog)
        let group = c["groups"]?.arrayValue?.first { $0["name"] == .string("节点") }
        #expect(group == .object(["name": .string("节点"), "members": .array([.string("proxy-2")])]))
        #expect(c["nodes"]?.arrayValue?.first?["name"] == .string("proxy-2"))
        // The private rule is added once.
        let d = ImportPlan.addNodes(c, nodes: .list([]), group: "节点", catalog: catalog)
        #expect(d["rules"]?.arrayValue?.count == 1)
    }

    @Test func newGroupReservesNamesBeforeNumberingNodes() throws {
        let base = try decode("""
            {"nodes":[{"name":"导入的节点"}],"endpoints":[{"name":"导入的节点-2"}],
             "subscriptions":[{"name":"导入的节点-3"}],"groups":[{"name":"导入的节点-4","members":["direct"]}],
             "final":"导入的节点-4"}
            """)
        let added = ImportPlan.Nodes.list(["Node", "Узел", "导入的节点-5", "导入的节点"].map {
            .object(["name": .string($0), "type": .string("tsubasa")])
        })
        let choices = ImportPlan.groupChoices(nodes: added, existing: ["导入的节点-4"], taken: Profile.names(base))
        #expect(choices == ["导入的节点-6", "导入的节点-4"])
        for choice in choices {
            let next = ImportPlan.addNodes(base, nodes: added, group: choice, catalog: catalog)
            let group = try #require(Profile.group(choice, in: next))
            let members = ["Node", "Узел", "导入的节点-5", choice == choices.first ? "导入的节点-7" : "导入的节点-6"]
            #expect(Profile.members(group) == (choice == choices.first ? [] : ["direct"]) + members)
            #expect(Profile.nodes(next).dropFirst().compactMap(Profile.name) == members)
            #expect(next["final"] == base["final"] && next["rules"] == nil)
        }
    }

    @Test func importNamesAreIndependentOfTheProcessLanguage() async {
        // The language is shared by all suites. Change it only in a child process.
        await #expect(processExitsWith: .success) {
            for code in ["en", "ru", "zh"] {
                TextTable.language = code
                let nodes = ImportPlan.Nodes.list([.object(["name": .string("Node")]), .object(["name": .string("Узел")])])
                let choices = ImportPlan.groupChoices(nodes: nodes, existing: [], taken: [])
                let next = ImportPlan.addNodes(.object([:]), nodes: nodes, group: choices[0], catalog: .empty)
                try #require(Profile.final(next) == "导入的节点")
                try #require(ImportPlan.profileName("", taken: []) == "导入的配置")
                try #require(ImportPlan.profileName(for: URL(filePath: "/tmp/默认.jsonc"), taken: ["导入的配置"]) == "导入的配置 2")
                try #require(ImportPlan.profileName("Узел", taken: []) == "Узел")
            }
        }
    }

    @Test func sourceTagsComeFromTheHost() {
        #expect(ImportPlan.sourceName("https://sub.airport.example/s?token=x", taken: []) == "airport")
        #expect(ImportPlan.sourceName("https://sub.airport.example/s", taken: ["airport"]) == "airport (2)")
        #expect(ImportPlan.sourceName("http://192.0.2.7:8080/s", taken: []) == "192.0.2.7")
        #expect(ImportModel.address("  https://example.com/p \n") == "https://example.com/p")
        #expect(ImportModel.address("vless://x\nvless://y") == nil)
    }

    /// A connected store and the import of `input` with its preview.
    private func imported(_ input: String, _ kernel: SampleKernel) async throws -> ImportModel {
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.runtime != nil && !store.catalog.isEmpty })
        let model = ImportModel(store: store)
        model.input = input
        model.previewInput()
        try #require(await until { model.preview != nil })
        return model
    }

    @Test func nodesAreNotAddedToAnotherConfigurationThanPreviewed() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.configImport.name, with: "not a preview")
        let model = try await imported("naive+https://alice:pw@example.com:443#a", kernel)
        #expect(model.heading == "把节点加进「日常」")
        model.input += "b"
        #expect(model.heading == "导入为新配置")
        model.previewInput()
        try #require(await until { model.preview != nil })
        var view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        view.file.path = "/tmp/another-profile.jsonc"
        kernel.respond(Methods.configGet.name, with: view)
        model.apply()
        #expect(await until { model.error != nil })
        #expect(!model.done && !kernel.calls.contains(Methods.configWrite.name))
    }

    @Test func anAddressBecomesANewConfigurationThatFollowsIt() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.profileCreate.name, with: CreatedProfile(name: "示例机场"))
        let model = try await imported("https://example.com/profile", kernel)
        guard case .config(_, let counts, let url)? = model.preview else { Issue.record("no preview"); return }
        #expect(counts.rules == 48 && url == "https://example.com/profile")
        #expect(model.title == "示例机场" && model.heading == "导入为新配置")
        model.apply()
        #expect(await until { model.done })
        // The kernel names it, and what is in use stays as it is.
        let create = try decode(try #require(kernel.sent.last { $0.method == "profile.create" }).params)
        #expect(create["url"] == .string("https://example.com/profile") && create["select"] == .bool(true))
        #expect(create["name"] == nil && create["config"] == nil)
        #expect(!kernel.calls.contains(Methods.configWrite.name))
        // It took the place of another, which can be used again.
        #expect(model.replaced == "日常" && model.said == "已导入，正在用「\(model.created ?? "")」")
    }

    @Test func anAddressThatIsThereAlreadyIsSaidToBe() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.profileCreate.name, with: CreatedProfile(existing: true, name: "示例机场"))
        let model = try await imported("https://example.com/profile", kernel)
        model.apply()
        #expect(await until { model.done })
        #expect(model.existing == "示例机场" && model.said == "已有「示例机场」，更新好了")
    }

    // MARK: Nodes for a configuration there is

    /// The nodes page's import on what the sample has, with its preview.
    private func adding(_ input: String, _ kernel: SampleKernel) async throws -> (WindowModel, ImportModel) {
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.runtime != nil && !store.catalog.isEmpty && !store.summary.components.isEmpty })
        let window = WindowModel(store: store)
        window.attach()
        window.page = .nodes
        window.beginAdding()
        try #require(await until { window.importer != nil })
        let model = try #require(window.importer)
        model.input = input
        model.previewInput()
        try #require(await until { model.preview != nil || model.error != nil })
        return (window, model)
    }

    private func patch(_ kernel: SampleKernel) throws -> [JSONValue] {
        let sent = try decode(try #require(kernel.sent.last { $0.method == "config.write" }).params)
        let text = try #require(sent["patch"]?.stringValue)
        return try decode(text).arrayValue ?? []
    }

    /// Of a whole configuration the nodes alone, where its user picks them, and no rule with them.
    @Test func aConfigurationThereIsTakesOnlyTheNodes() async throws {
        let kernel = SampleKernel()
        let (window, model) = try await adding("https://more.example.com/profile", kernel)
        defer { window.detach() }
        #expect(model.into == "日常")
        guard case .nodes(.source(let name, _), let count, _)? = model.preview else { Issue.record("no nodes"); return }
        #expect(name == "示例机场" && count == 7 && model.group == "proxy")
        #expect(await model.applied())
        let ops = try patch(kernel)
        #expect(ops.map { "\($0["section"]?.stringValue ?? "") \($0["name"]?.stringValue ?? "")" }.sorted() == ["groups proxy", "subscriptions \(name)"])
        #expect(!kernel.calls.contains(Methods.profileCreate.name))
        #expect(model.said == "已把 7 个节点加进「日常」" && model.created == nil && model.source == name)
        window.closeImport()
        #expect(window.importer == nil && window.said.word?.text == "已把 7 个节点加进「日常」" && window.said.word?.undoable == false)
    }

    /// The provider the configuration follows keeps its name for its nodes: another subscription
    /// called the same gets the number.
    @Test func aSubscriptionCalledLikeTheProviderGetsTheNumber() async throws {
        let kernel = SampleKernel()
        var managed = SampleKernel.managed(now: Date())
        managed.name = "示例机场"
        kernel.respond(Methods.managedStatus.name, with: managed)
        let (window, model) = try await adding("https://more.example.com/profile", kernel)
        defer { window.detach() }
        guard case .nodes(.source(let name, _), _, _)? = model.preview else { Issue.record("no nodes"); return }
        #expect(name == "示例机场 (2)")
    }

    @Test func aFilesNodesAreWrittenWithoutARule() async throws {
        let kernel = SampleKernel()
        let (window, model) = try await adding("proxies: []", kernel)
        defer { window.detach() }
        guard case .nodes(.list(let nodes), 7, _)? = model.preview else { Issue.record("no nodes"); return }
        #expect(await model.applied())
        #expect(try patch(kernel).compactMap { $0["section"]?.stringValue }.sorted() == ["groups"] + Array(repeating: "nodes", count: nodes.count))
    }

    @Test func aSubscriptionThereAlreadyIsOnlyUpdated() async throws {
        let kernel = SampleKernel()
        let view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        let there = try #require(view.file.config["subscriptions"]?.arrayValue?.first)
        let (window, model) = try await adding(try #require(there["url"]?.stringValue), kernel)
        defer { window.detach() }
        let nodes = try #require(window.nodes)
        #expect(await until { nodes.subscriptions.contains { $0.name == Profile.name(there) } })
        // The kernel tells of an update that brought other nodes, not of one that brought the same.
        var list = nodes.subscriptions
        let i = try #require(list.firstIndex { $0.name == Profile.name(there) })
        list[i].checkedMs = (list[i].currentMs ?? 0) + 60_000
        kernel.respond(Methods.subscriptionList.name, with: list)
        #expect(await model.applied())
        #expect(nodes.subscriptions == list)
        #expect(kernel.calls.contains(Methods.subscriptionUpdate.name) && !kernel.calls.contains(Methods.configWrite.name))
        #expect(model.existing == Profile.name(there) && model.said == "「\(model.existing ?? "")」已经在里面，更新好了")
    }

    /// Its menu has no page of the source to say in what went wrong.
    @Test func aSourceDeletedFromItsMenuSaysWhenItCannot() async throws {
        let kernel = SampleKernel()
        let (window, _) = try await adding("https://more.example.com/profile", kernel)
        defer { window.detach() }
        let nodes = try #require(window.nodes)
        #expect(await until { nodes.sourceValue("airport") != nil })
        #expect(nodes.isSource("airport") && nodes.deleteMessage("airport").hasPrefix("它的节点会一起消失。"))
        kernel.respond(Methods.configWrite.name, with: "not a version")
        nodes.deleteSource("airport")
        #expect(await until { window.store.actionError?.hasPrefix("删除失败：") == true })
        #expect(nodes.sourceError == nil)
    }

    /// As much as when the whole configuration comes from there.
    @Test func theProvidersOwnAddressIsOnlyUpdated() async throws {
        let kernel = SampleKernel()
        let address = "https://more.example.com/profile"
        var view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        view.file.config = .object(["managed": .object(["url": .string(address)])])
        kernel.respond(Methods.configGet.name, with: view)
        var managed = SampleKernel.managed(now: Date())
        managed.name = "示例机场"
        for method in [Methods.managedStatus.name, Methods.managedUpdate.name] { kernel.respond(method, with: managed) }
        let (window, model) = try await adding(address, kernel)
        defer { window.detach() }
        guard case .nodes(.source("示例机场", _), _, _)? = model.preview, model.there else { Issue.record("not known"); return }
        #expect(await model.applied())
        #expect(kernel.calls.contains(Methods.managedUpdate.name) && window.store.takeoverRequest == nil)
        #expect(model.said == "「示例机场」已经在里面，更新好了" && model.source == nil)
        window.closeImport()
        #expect(window.nodes?.initialScope == .provider)
    }

    /// With nothing to add to it is the import that brings the first.
    @Test func withoutAConfigurationTheNodesPageImportsOne() async throws {
        let kernel = SampleKernel()
        var view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        view.file.path = nil
        kernel.respond(Methods.configGet.name, with: view)
        #expect(await ImportModel.adding(to: KernelStore(connection: kernel)).into == nil)
    }

    /// Said at the foot of the page, with the way back where another was in use.
    @Test(arguments: [true, false])
    func whatWasImportedIsSaidOnceTheSheetIsGone(another: Bool) async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.profileCreate.name, with: CreatedProfile(name: "示例机场"))
        if !another { kernel.respond(Methods.profileList.name, with: [ProfileInfo]()) }
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.runtime != nil && !store.catalog.isEmpty })
        let window = WindowModel(store: store)
        window.attach()
        defer { window.detach() }
        window.beginImport()
        let model = try #require(window.importer)
        model.input = "https://example.com/profile"
        model.previewInput()
        try #require(await until { model.preview != nil })
        #expect(await model.applied())
        window.closeImport()
        let word = try #require(window.said.word)
        #expect(window.importer == nil && word.text == "已导入，正在用「示例机场」")
        #expect(word.undoable == another)
        if another { #expect(word.undoing == "换回「日常」") }
    }

    /// 正在用「…」 goes as soon as it is not so any more, however that came.
    @Test func whatWasImportedIsSaidToBeInUseOnlyWhileItIs() async throws {
        let kernel = SampleKernel()
        let window = WindowModel(store: KernelStore(connection: kernel))
        window.store.start()
        window.attach()
        defer { window.detach() }
        try #require(await until { window.store.runtime != nil })
        let tell = { window.said.tell("已导入，正在用「b」", about: "b", undo: {}) }
        // Read before the switch: not news of another switch.
        window.said.uses("a")
        tell()
        window.said.uses("a")
        #expect(window.said.word != nil)
        window.said.uses("b")
        #expect(window.said.word != nil)
        kernel.push(.profileChanged(ProfileName(name: "a")))
        #expect(await until { window.said.word == nil })
        // Something else said after it stays.
        window.said.uses("b")
        tell()
        window.said.tell("已删除")
        window.said.uses("a")
        #expect(window.said.word?.text == "已删除")
    }

    @Test func textBecomesANewConfigurationSwitchedTo() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.profileCreate.name, with: CreatedProfile(name: "导入的配置"))
        kernel.respond(Methods.profileSwitch.name, with: Version(generation: 53))
        let model = try await imported("proxies: []", kernel)
        model.apply()
        #expect(await until { model.done })
        let create = try decode(try #require(kernel.sent.last { $0.method == "profile.create" }).params)
        #expect(create["name"] == .string("导入的配置") && create["url"] == nil)
        let config = try decode(try #require(create["config"]?.stringValue))
        #expect(config["rules"]?.arrayValue?.count == 48 && config["endpoints"] != nil)
        #expect(kernel.calls.contains(Methods.profileSwitch.name) && !kernel.calls.contains(Methods.configWrite.name))
    }

    @Test func aBrokenConfigurationSaysWhere() async throws {
        let kernel = SampleKernel()
        let wrong: JSONValue = .object([
            "line": .number(2), "column": .number(3), "path": .string("/final"), "message": .string("unknown reference"),
            "code": .string("config.unknown_reference"),
            "params": .object(["line": .number(2), "column": .number(3), "path": .string("/final")]),
        ])
        kernel.respond(Methods.configImport.name, with: RpcError(
            code: ErrorCode.invalidConfig, data: .object(["diagnostics": .array([wrong])]), message: "Invalid configuration",
            reasonCode: .rpcInvalidConfig))
        kernel.respond(Methods.subscriptionParse.name, with: "not a list")
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.runtime != nil && !store.catalog.isEmpty })
        let model = ImportModel(store: store)
        model.input = "{\n  \"final\": \"x\"\n}"
        model.previewInput()
        #expect(await until { !model.busy })
        #expect(model.preview == nil && model.error == "配置无效：第 2 行 · 指向的名字不存在 · /final")
    }

    @Test func aFailedDownloadCannotBecomeAnEmptySubscription() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.configImport.name, with: "not a preview")
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.runtime != nil && !store.catalog.isEmpty })
        let model = ImportModel(store: store)
        let url = "https://sub.example.org/path-secret?api_key=test-secret"
        model.input = url
        model.previewInput()
        #expect(await until { !model.busy })
        #expect(model.preview == nil && model.error != nil && model.input == url)
        #expect(model.error?.contains("secret") != true)
        model.apply()
        #expect(await until { !model.busy })
        #expect(!kernel.calls.contains(Methods.configWrite.name))

        var p = SampleKernel.importPreview
        p.format = .rivulet
        p.fragment.groups = []
        p.fragment.rules = []
        p.fragment.subscriptions = []
        p.fragment.final = "block"
        p.fragment.nodes = [.object(["type": .string("naive"), "name": .string("A")])]
        kernel.respond(Methods.configImport.name, with: p)
        model.previewInput()
        #expect(await until { !model.busy })
        guard case .nodes(.source(_, let source), let count, let skipped)? = model.preview else {
            Issue.record("missing valid subscription"); return
        }
        #expect(count == 1 && source == url && !skipped.isEmpty)
    }

    /// Named by its provider, or by the address: a provider may say nothing, as an earlier
    /// kernel does.
    @Test func whatWasReadIsCalledWhatTheProviderCallsIt() async throws {
        for (name, title, tag) in [("南风", "南风", "南风"), (nil, "sub.example.org", "example")] as [(String?, String, String)] {
            let kernel = SampleKernel()
            var read = SampleKernel.importPreview
            read.name = name
            kernel.respond(Methods.configImport.name, with: read)
            #expect(try await imported("https://sub.example.org/s?token=x", kernel).title == title)
            read.format = .rivulet
            read.fragment.groups = []
            read.fragment.rules = []
            read.fragment.subscriptions = []
            kernel.respond(Methods.configImport.name, with: read)
            let nodes = try await imported("https://sub.example.org/s?token=x", kernel)
            guard case .nodes(.source(let named, _), _, _)? = nodes.preview else { Issue.record("no nodes"); return }
            #expect(named == tag)
        }
        #expect(ImportPlan.sourceName("https://a.example", called: "南风", taken: ["南风"]) == "南风 (2)")
        #expect(ImportPlan.sourceName("https://a.example", called: String(repeating: "风", count: 33), taken: []).utf8.count == 60)
    }

    @Test func overviewNeverDisplaysProviderCredentials() {
        for (url, host) in [("https://alice:key@sub.example.org/path-secret?token=test", "sub.example.org"), ("invalid-secret", "订阅地址")] {
            let config = JSONValue.object(["managed": .object(["url": .string(url)])])
            #expect(ConfigText.contents(config, catalog: catalog).managed == host)
        }
    }

    @Test func textThatIsNotAConfigurationIsReadAsNodes() async {
        let kernel = SampleKernel()
        kernel.respond(Methods.configImport.name, with: "not a preview")
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.runtime != nil })
        let model = ImportModel(store: store)
        model.input = "naive+https://alice:pw@example.com:443#a"
        model.previewInput()
        #expect(await until { model.preview != nil })
        guard case .nodes(.list(let list), let count, let skipped)? = model.preview else { Issue.record("no nodes"); return }
        #expect(list.count == 4 && count == 4 && skipped.count == 1)
        // A new group first, then the configuration's own (not the node source's group).
        #expect(model.groupChoices == ["导入的节点", "proxy", "udp"])
        #expect(model.group == "导入的节点" && !model.setsRoute)
    }

    @Test func managedStatusAndTakeover() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.managedStatus.name, with: SampleKernel.managed(now: Date()))
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.isManaged })
        // Who supplies the whole of it is a source of nodes, with nothing to change by itself.
        #expect(await until { !store.providerNodes.isEmpty })
        let source = try #require(SourceOverview(providerOf: store))
        #expect(source.count == store.providerNodes.count)
        #expect(source.tag == store.managed?.name ?? ConfigText.providerHost(store.managed?.source ?? "") && !source.editable && !source.local)
        store.updateManaged()
        #expect(await until { kernel.calls.contains("managed.update") && !store.managedBusy })
        // A change asks first; confirming takes over, then the change runs.
        var ran = false
        store.requestTakeover { ran = true }
        #expect(await until { store.takeoverRequest != nil })
        #expect(!ran)
        #expect(store.takeoverRequest?.consequence == TextTable.text(.message, "customize_nodes_update"))
        store.confirmTakeover()
        #expect(await until { ran })
        #expect(kernel.calls.contains("config.takeover"))
        #expect(!store.isManaged && SourceOverview(providerOf: store) == nil)
        // Not managed: it runs at once.
        var again = false
        store.requestTakeover { again = true }
        #expect(await until { again })
        #expect(store.takeoverRequest == nil)
    }

    @Test func pendingAndFailedEventsRefresh() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.runtime != nil })
        kernel.respond(Methods.managedStatus.name, with: SampleKernel.managed(now: Date(), pending: true))
        kernel.push(.managedPending(ManagedPending(reason: "waiting")))
        #expect(await until { store.managed?.pending != nil })
    }
}

@Suite struct AddSourceTests {
    @Test func addsOnlyTheSourceAndLeavesRoutingAlone() {
        let file: JSONValue = .object([
            "groups": .array([.object(["name": .string("proxy"), "members": .array([.string("a")])])]),
            "final": .string("proxy"),
        ])
        let own = ImportPlan.addSource(file, name: "airport", url: "https://sub.example.com/x", into: nil)
        #expect(own["subscriptions"]?.arrayValue?.first?["url"]?.stringValue == "https://sub.example.com/x")
        #expect(own["groups"] == file["groups"] && own["final"] == file["final"])
        let joined = ImportPlan.addSource(file, name: "airport", url: "https://sub.example.com/x", into: "proxy")
        #expect(joined["groups"]?.arrayValue?.first.map(Profile.sources) == ["airport"])
        #expect(joined["final"] == file["final"])
    }
}

@Suite struct SourceEditTests {
    let file: JSONValue = .object([
        "subscriptions": .array([.object(["type": .string("remote"), "name": .string("a"), "url": .string("https://x/y")])]),
        "groups": .array([
            .object(["name": .string("proxy"), "members": .array([.string("a"), .string("n")]), "default": .string("a")]),
            .object(["type": .string("urltest"), "name": .string("hk"), "subscriptions": .array([.string("a")]), "include": .string("HK")]),
        ]),
        "final": .string("proxy"),
        "rules": .array([.object(["to": .string("a")])]),
    ])

    @Test func aNewNameIsARename() throws {
        let rename: JSONValue = .object([
            "op": .string("rename"), "section": .string("subscriptions"), "name": .string("a"), "to": .string("b"),
        ])
        var value: [String: JSONValue] = ["type": .string("remote"), "name": .string("b"), "url": .string("https://x/y")]
        #expect(SourceEdit.replacing("a", with: .object(value), in: file) == [rename])
        value["url"] = .string("https://x/z")
        let both = try #require(SourceEdit.replacing("a", with: .object(value), in: file))
        #expect(both.count == 2 && both[0] == rename && both[1]["value"] == .object(value))
        #expect(SourceEdit.replacing("gone", with: .object(value), in: file) == nil)
    }
}
