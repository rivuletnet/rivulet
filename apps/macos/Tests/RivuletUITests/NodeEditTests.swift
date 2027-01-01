import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@Suite struct NodeEditTests {
    let catalog = Catalog(schema: SampleKernel.schema)
    var config: JSONValue { .object(["nodes": .array(SampleKernel.sampleNodes), "groups": .array(SampleKernel.sampleGroups)]) }

    func field(_ type: String, _ name: String) -> Catalog.Field {
        let spec = catalog.spec(type)!
        return (spec.primary + spec.more).first { $0.name == name }!
    }

    /// A subscription's nodes among the members stay before what they were before.
    @Test func aSubscriptionsNodesStayInPlace() throws {
        let sub = JSONValue.object(["subscription": .string("airport")])
        let old = JSONValue.array([.string("mine"), sub, .string("direct")])
        #expect(Profile.members(["mine", "direct", "new"], keeping: old) == .array([.string("mine"), sub, .string("direct"), .string("new")]))
        #expect(Profile.members(["direct"], keeping: old) == .array([sub, .string("direct")]))
        #expect(Profile.members(["mine"], keeping: old) == .array([.string("mine"), sub]))
        #expect(Profile.members([], keeping: old) == .array([sub]))
        let group: [String: JSONValue] = ["name": .string("pick"), "default": .string("hk"), "members": old]
        let file = JSONValue.object(["nodes": .array([.object(["name": .string("mine")])]), "groups": .array([.object(group)])])
        let ops = ComponentRemoval("mine", section: "nodes", in: file, catalog: catalog).ops
        let value = try #require(ops.last?["value"])
        #expect(value["members"] == .array([sub, .string("direct")]) && value["default"] == .string("hk"))
    }

    @Test func inputKindsComeFromTheSchema() {
        #expect(catalog.input(field("naive", "server")) == .string)
        #expect(catalog.input(field("hysteria2", "server_ports")) == .list)
        #expect(catalog.input(field("naive", "password")) == .secret)
        #expect(catalog.input(field("naive", "detour")) == .reference)
        if case .nested(let sub) = catalog.input(field("naive", "tls")) {
            #expect(sub.contains { $0.name == "server_name" })
        } else {
            Issue.record("tls is nested settings")
        }
        if case .select(let choices) = catalog.input(field("shadowsocks", "method")) {
            #expect(choices.first == .string("2022-blake3-aes-128-gcm"))
        } else {
            Issue.record("method is a choice")
        }
        #expect(catalog.input(field("snell", "psk")) == .secret)
        #expect(catalog.input(field("tsubasa", "relay_password")) == .secret)
        #expect(catalog.defaultValue(field("tsubasa", "pq")) == .bool(true))
        let streams = field("tsubasa", "streams")
        #expect(catalog.defaultValue(streams) == nil)
        #expect(catalog.input(streams) == .select([.bool(true), .bool(false)]))
    }

    @Test func newComponentsStartUsable() {
        let ss = catalog.newComponent(catalog.spec("shadowsocks")!, name: "x")
        #expect(ss["method"] == .string("2022-blake3-aes-128-gcm"), "a required choice starts at the first")
        #expect(ss["name"] == .string("x") && ss["server"] == nil && ss["password"] == nil)
        #expect(ComponentCheck.problem(ss, original: nil, taken: [], catalog: catalog) == "填上服务器")
        var filled = ss
        filled["server"] = .string("h.example.com:8388")
        #expect(ComponentCheck.problem(filled, original: nil, taken: [], catalog: catalog) == "填上密码")
        filled["password"] = .string("p")
        #expect(ComponentCheck.problem(filled, original: nil, taken: [], catalog: catalog) == nil)
        #expect(ComponentCheck.problem(filled, original: nil, taken: ["x"], catalog: catalog) == "已经有一个叫「x」的出口")
        filled["min_idle_session"] = .string("five")
        let anytls = filled.merging(["type": .string("anytls")]) { _, n in n }
        #expect(ComponentCheck.problem(anytls, original: nil, taken: [], catalog: catalog)?.contains("数字") == true)
        #expect(NodesModel.uniqueTag("naive", taken: ["naive", "naive-2"]) == "naive-3")
    }

    @Test func savingRenamesInGroups() {
        let value: JSONValue = .object(["name": .string("tokyo"), "type": .string("snell"), "server": .string("h:1")])
        let ops = ComponentChange.save(
            value, kind: .node, original: "tokyo-snell6", memberOf: ["proxy": true, "udp": false], in: config, catalog: catalog)
        let json = RuleChange.json(ops)
        #expect(ops.first?["op"] == .string("rename") && ops.first?["to"] == .string("tokyo"))
        #expect(!json.contains(#""op":"remove""#))
        #expect(json.contains(#"{"name":"tokyo","op":"upsert","section":"nodes""#))
        // Proxy gets the new name from the kernel; it leaves udp.
        #expect(!json.contains(#""name":"proxy","op":"upsert""#))
        #expect(json.contains(#""members":["direct"]"#))
        #expect(json.contains(#""name":"udp","op":"upsert","section":"groups""#))
        // Unchanged memberships leave groups alone.
        let same = ComponentChange.save(
            .object(["name": .string("hk-ss"), "type": .string("shadowsocks")]), kind: .node, original: "hk-ss", memberOf: [:],
            in: config, catalog: catalog)
        #expect(same.count == 1)
        // A new name alone is nothing but a rename.
        guard case .object(var entry)? = Profile.nodes(config).first(where: { Profile.name($0) == "hk-ss" }) else {
            Issue.record("missing node")
            return
        }
        entry["name"] = .string("hk")
        let renamed = ComponentChange.save(.object(entry), kind: .node, original: "hk-ss", memberOf: [:], in: config, catalog: catalog)
        #expect(renamed == [.object([
            "op": .string("rename"), "section": .string("nodes"), "name": .string("hk-ss"), "to": .string("hk"),
        ])])
    }

    /// The cases that every client keeps to.
    @Test func deletingTakesWhatIsLeftWithNothingWithIt() throws {
        struct File: Decodable {
            struct Case: Decodable { let name: String, config: JSONValue, section: String, remove: String, ops: [JSONValue], places: [String], says: String }
            let cases: [Case]
        }
        let file = ConclusionsFixtureTests.root.appendingPathComponent("apps/cases/removals.json")
        let cases = try JSONDecoder().decode(File.self, from: Data(contentsOf: file)).cases
        #expect(!cases.isEmpty)
        for c in cases {
            let removal = ComponentRemoval(c.remove, section: c.section, in: c.config, catalog: catalog)
            #expect(removal.ops == c.ops, "\(c.name)")
            #expect(removal.places == c.places, "\(c.name)")
            #expect(removal.says == c.says, "\(c.name)")
        }
    }

    @Test func whatGoesThroughANodeHasToBeChangedBeforeItGoes() {
        let via: JSONValue = .object(["name": .string("via"), "type": .string("socks"), "server": .string("h"), "detour": .string("hk-naive")])
        let nodes: JSONValue = .object(["nodes": .array(SampleKernel.sampleNodes + [via])])
        #expect(ComponentRemoval("hk-naive", section: "nodes", in: nodes, catalog: catalog).places == ["「via」的经过的出站是「hk-naive」"])
        #expect(ComponentRemoval("direct", section: "nodes", in: config, catalog: catalog).places.isEmpty)
    }
}

@MainActor @Suite struct NodesModelTests {
    func page() async -> (SampleKernel, WindowModel, NodesModel) {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        _ = await until { !store.catalog.isEmpty && !store.summary.components.isEmpty && store.runtime != nil }
        let model = WindowModel(store: store)
        model.attach()
        model.page = .nodes
        let nodes = model.nodes!
        _ = await until { nodes.effective != .null }
        return (kernel, model, nodes)
    }

    @Test func inspectorSurvivesPageSwitchAndRejectsStaleSource() async throws {
        let (kernel, window, nodes) = await page()
        defer { window.detach() }
        nodes.selection = "airport"
        nodes.sourceTab = .settings
        var draft = nodes.sourceDraft("airport")
        try #require(!draft.isEmpty)
        draft["name"] = .string("new-source")
        nodes.changeSource("airport", to: draft)
        window.page = .logs
        #expect(window.hasDraft && window.nodes == nil)
        window.page = .nodes
        #expect(window.nodes === nodes && nodes.sourceDraft("airport") == draft)
        var view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        view.file.path = "/tmp/other.jsonc"
        kernel.respond(Methods.configGet.name, with: view)
        await nodes.load()
        nodes.saveSource("airport", value: .object(draft))
        #expect(nodes.inspectorStale && nodes.sourceError != nil && !kernel.calls.contains(Methods.configWrite.name))
        nodes.resetSource()
        #expect(!nodes.inspectorDirty && !nodes.inspectorStale)
        nodes.selection = "tokyo-naive"
        nodes.editing?.value["password"] = .string("draft")
        window.page = .settings
        window.page = .nodes
        #expect(window.nodes?.editing?.value["password"] == .string("draft"))
    }

    @Test func editAndWrite() async {
        let (kernel, model, nodes) = await page()
        nodes.selection = "tokyo-naive"
        let e = try! #require(nodes.editing)
        #expect(e.original == "tokyo-naive" && e.memberOf["proxy"] == true && e.mode == .write)
        #expect(nodes.change(e) == nil, "nothing changed yet")
        nodes.editing?.value["password"] = .string("new")
        nodes.schedulePlan()
        #expect(await until { nodes.plan != nil })
        nodes.commit(.write)
        #expect(await until { kernel.calls.contains("config.write") })
        let sent = try! #require(kernel.sent.last { $0.method == "config.write" })
        #expect(sent.params.contains("upsert") && sent.params.contains("new"))
        model.detach()
    }

    @Test func newNodeUsesCurrentGroupAndValidatesTheLatestMembership() async throws {
        let (kernel, model, nodes) = await page()
        defer { model.detach() }
        nodes.beginNewNode(type: "naive", in: .group("udp"))
        var edit = try #require(nodes.editing)
        #expect(edit.memberOf["udp"] == true && edit.memberOf["proxy"] == false)
        edit.value["server"] = .string("127.0.0.1:443")
        #expect(await nodes.prepareEditorSave(edit))
        let sent = kernel.sent.filter { $0.method == Methods.configPlan.name }.count
        edit.memberOf["proxy"] = true
        #expect(await nodes.prepareEditorSave(edit))
        #expect(kernel.sent.filter { $0.method == Methods.configPlan.name }.count == sent + 1)
        #expect(nodes.destination(for: edit) == .group("udp"))
        let ops = try #require(nodes.change(edit)?.write)
        let updated = ops.filter { $0["section"] == .string("groups") }
        #expect(Set(updated.compactMap { $0["name"]?.stringValue }) == ["proxy", "udp"])
        #expect(updated.allSatisfy { Profile.members($0["value"] ?? .null).contains(edit.name) })
        for scope in [NodeScope.all, .source("airport")] {
            nodes.beginNewNode(in: scope)
            let local = try #require(nodes.editing)
            #expect(!local.memberOf.values.contains(true))
            #expect(nodes.destination(for: local) == .all)
        }
        #expect(!kernel.calls.contains(Methods.configWrite.name))
    }

    @Test func switchingProtocolsPreservesInputsWithoutWritingInactiveFields() async throws {
        let (_, model, nodes) = await page()
        defer { model.detach() }
        nodes.beginNewNode(type: "naive", in: .group("proxy"))
        var draft = NodeCreation(try #require(nodes.editing), taken: nodes.tags)
        let naive = try #require(nodes.catalog.spec("naive"))
        let vless = try #require(nodes.catalog.spec("vless"))
        draft.edit.value["server"] = .string("[::1]:443")
        draft.edit.value["username"] = .string("sample")
        draft.edit.value["password"] = .string("sample")
        draft.select(vless, catalog: nodes.catalog, taken: nodes.tags)
        #expect(draft.edit.name == "vless" && draft.edit.value["server"] == .string("[::1]:443"))
        #expect(draft.edit.value["username"] == nil && draft.edit.value["password"] == nil)
        draft.edit.value["name"] = .string("Tokyo")
        draft.edit.value["uuid"] = .string("sample")
        draft.edit.value["transport"] = .object(["type": .string("ws")])
        let tsubasa = try #require(nodes.catalog.spec("tsubasa"))
        draft.select(tsubasa, catalog: nodes.catalog, taken: nodes.tags)
        #expect(draft.edit.value["transport"] == nil)
        draft.select(naive, catalog: nodes.catalog, taken: nodes.tags)
        #expect(draft.edit.name == "Tokyo" && draft.edit.value["uuid"] == nil)
        #expect(draft.edit.value["username"] == .string("sample") && draft.edit.memberOf["proxy"] == true)
    }

    @Test func singleLinkImportUsesOnlyTheTextParserAndPreservesTheDraftOnFailure() async throws {
        let (kernel, model, nodes) = await page()
        defer { model.detach() }
        nodes.beginNewNode(in: .all)
        let entry = JSONValue.object(["type": .string("naive"), "name": .string("proxy"), "server": .string("127.0.0.1:443")])
        let before = kernel.sent.count
        kernel.respond(Methods.subscriptionParse.name, with: SubscriptionImport(nodes: [entry], skipped: []))
        let value = try await nodes.singleNode("naive+https://127.0.0.1")
        #expect(value["name"] == .string("proxy-2"))
        kernel.respond(Methods.subscriptionParse.name, with: SubscriptionImport(nodes: [entry, entry], skipped: []))
        await #expect(throws: NodesModel.NodeInputError.multiple) { try await nodes.singleNode("two") }
        #expect(nodes.editing?.value["server"] == nil)
        let calls = kernel.sent.dropFirst(before).map(\.method)
        #expect(calls.filter { $0 == Methods.subscriptionParse.name }.count == 2)
        #expect(!calls.contains(Methods.configWrite.name) && !calls.contains(Methods.subscriptionUpdate.name))
    }

    @Test func changingTypeDropsIncompatibleObfuscation() async {
        let (_, model, nodes) = await page()
        nodes.beginNewNode(type: "hysteria2")
        nodes.editing?.value["obfs"] = .object(["type": .string("salamander"), "password": .string("private")])
        nodes.editing?.value["password"] = .string("shared")
        nodes.setType("tsubasa")
        #expect(nodes.editing?.value["obfs"] == nil)
        #expect(nodes.editing?.value["password"] == .string("shared"))
        model.detach()
    }

    @Test func newNodeGroupAndDelete() async {
        let (kernel, model, nodes) = await page()
        nodes.beginNewNode(type: "anytls")
        let e = try! #require(nodes.editing)
        #expect(e.original == nil && e.type == "anytls" && e.name == "anytls" && e.memberOf["proxy"] == true)
        #expect(nodes.problem(e) == "填上服务器")
        nodes.setType("socks")
        #expect(nodes.editing?.type == "socks" && nodes.editing?.name == "anytls", "the name stays")
        nodes.beginNewGroup(members: ["hk-ss"])
        #expect(nodes.editing?.value["members"] == .array([.string("hk-ss")]) && nodes.editing?.kind == .group)
        #expect(nodes.problem(nodes.editing!) == nil)
        let group = try! #require(nodes.editing?.name)
        nodes.commit(.temporary)
        #expect(await until { kernel.calls.contains("overlay.add") })
        let sent = try! #require(kernel.sent.last { $0.method == Methods.overlayAdd.name })
        let overlay = try! JSONDecoder().decode(NewOverlay.self, from: Data(sent.params.utf8))
        #expect(overlay.note == "+ \(group)")
        #expect(nodes.deleteMessage("us-naive").contains("组「proxy」") && nodes.deleteProblem("us-naive").isEmpty)
        nodes.delete("us-naive", mode: .write)
        #expect(await until { kernel.sent.contains { $0.method == "config.write" && $0.params.contains("remove") } })
        model.detach()
    }
}
