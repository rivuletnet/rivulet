import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@Suite struct RuleEditTests {
    func json(_ text: String) -> JSONValue {
        try! JSONDecoder().decode(JSONValue.self, from: Data(text.utf8))
    }
    func text(_ v: JSONValue) -> String { RuleText.canonical(v) }

    @Test func draftRoundTrip() {
        let rule = json(#"{"name": "n", "domain_suffix": ["a.com", "b.com"], "port": 443, "not": {"mode": ["global"]}, "to": "proxy"}"#)
        #expect(text(RuleDraft(rule: rule).rule) == text(rule))
        let reject = json(#"{"ip_is_private": true, "action": "reject", "method": "drop", "disabled": true}"#)
        #expect(text(RuleDraft(rule: reject).rule) == text(reject))
        // Kept as they are: conditions the rows cannot show.
        let any = json(#"{"any": [{"port": 1}, {"port": 2}], "to": "x"}"#)
        #expect(text(RuleDraft(rule: any).rule) == text(any))
    }

    /// A Wi-Fi name keeps its commas and spaces; the current one joins those typed.
    @Test func networkConditionsKeepTheirValues() {
        let rule = json(#"{"network_type": ["wifi", "cellular"], "wifi_ssid": ["Cafe, 2nd floor", "home 5g"], "to": "proxy"}"#)
        var draft = RuleDraft(rule: rule)
        #expect(text(draft.rule) == text(rule))
        #expect(RuleText.conditions(rule) == "网络类型 Wi-Fi、蜂窝，Wi-Fi 名 Cafe, 2nd floor、home 5g")
        #expect(RuleText.tokens(json(#"{"not": {"network_type": "wired"}, "to": "x"}"#)) == ["网络类型 ≠ 有线"])
        let at = draft.rows.firstIndex { $0.field == "wifi_ssid" }!
        draft.rows[at].add("office")
        draft.rows[at].add("home 5g")
        #expect(draft.rule["wifi_ssid"] == .array(["Cafe, 2nd floor", "home 5g", "office"].map(JSONValue.string)))
    }

    @Test func aNetworkConditionSaysWhyItDecided() {
        let rule = json(#"{"name": "office", "wifi_ssid": "Office", "rule_set": ["corp"], "to": "direct"}"#)
        #expect(Explanation.missedWhy("wifi_ssid", rule) == "当前 Wi-Fi 不是 Office")
        #expect(Explanation.missedWhy("wifi_name_unavailable", rule) == "读不到当前 Wi-Fi 名")
        #expect(Explanation.missedWhy("network_unknown", rule) == "当前网络未知")
        #expect(Explanation.missedWhy("network_type", json(#"{"network_type": ["cellular", "wired"]}"#)) == "当前网络不是 蜂窝、有线")
        let now = json(#"{"network_type": "wifi", "wifi_ssid": "Office"}"#)
        let either = json(#"{"wifi_ssid": ["Home", "Office"], "to": "direct"}"#)
        #expect(Explanation.matchedWhy(either, destination: "example.com:443", mode: nil, network: now) == "当前 Wi-Fi 是 Office")
    }

    /// Only what the kernel cannot know is undecided: no network, or a Wi-Fi without a name.
    @MainActor @Test func aConditionOnAnUnknownNetworkIsUndecided() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.status.isOpen && store.info != nil })
        #expect(!store.undecided("wifi_ssid") && !store.undecided("network_type"))
        kernel.showNetwork(named: nil)
        await store.reloadSample()
        #expect(store.undecided("wifi_ssid") && !store.undecided("network_type") && !store.undecided("domain"))
    }

    @Test func rowsMergeAndNegate() {
        var d = RuleDraft()
        d.outbound = "direct"
        d.rows = [
            .init(field: "domain", text: "a.com, b.com"), .init(field: "domain", text: "c.com"),
            .init(negate: true, field: "port", text: "53"), .init(negate: true, field: "network", text: "udp"),
            .init(field: "domain_keyword", text: ""),
        ]
        #expect(
            text(d.rule)
                == text(json(#"{"domain": ["a.com", "b.com", "c.com"], "not": {"any": [{"port": 53}, {"network": ["udp"]}]}, "to": "direct"}"#)))
        #expect(d.problem(otherNames: []) == nil)
        d.outbound = ""
        #expect(d.problem(otherNames: []) == "选一个走向")
        d.outbound = "x"
        d.name = "dup"
        #expect(d.problem(otherNames: ["dup"]) == "已经有一条规则叫「dup」")
    }

    /// File: a, b, c. In effect: a, t (temporary), b, c.
    func sample() -> ([RuleOrigin], [JSONValue]) {
        let a = json(#"{"name": "a", "to": "x"}"#)
        let b = json(#"{"domain": ["b.com"], "to": "y"}"#)
        let c = json(#"{"name": "c", "to": "z"}"#)
        let t = json(#"{"name": "t", "to": "direct"}"#)
        let overlay = Overlay(createdAtMs: 0, id: 1, ops: .array([.object(["op": .string("insert_rule"), "section": .string("rules"), "value": t])]))
        let file = [a, b, c]
        let list = RuleOrigin.list(
            effective: .object(["rules": .array([a, t, b, c])]),
            file: .object(["rules": .array(file)]), overlays: [overlay])
        return (list, file)
    }

    @Test func changesAddressRulesInEachLayer() {
        let (list, file) = sample()
        let v = json(#"{"to": "new"}"#)
        // An unnamed rule goes by position: 2 in effect, 1 in the file.
        let r = RuleChange.replace(list, file: file, at: 2, with: v)
        #expect(RuleChange.json(r.overlay) == #"[{"op":"replace_rule","rule":2,"section":"rules","value":{"to":"new"}}]"#)
        #expect(RuleChange.json(r.write!) == #"[{"op":"replace_rule","rule":1,"section":"rules","value":{"to":"new"}}]"#)
        // A temporary rule has no place in the file.
        #expect(RuleChange.remove(list, file: file, at: 1).write == nil)
        // Inserting before the temporary rule: in the file before the next file rule.
        let i = RuleChange.insert(list, file: file, at: 1, value: v)
        #expect(RuleChange.json(i.overlay) == #"[{"before":"t","op":"insert_rule","section":"rules","value":{"to":"new"}}]"#)
        #expect(RuleChange.json(i.write!) == #"[{"before":1,"op":"insert_rule","section":"rules","value":{"to":"new"}}]"#)
        let end = RuleChange.insert(list, file: file, at: 4, value: v)
        #expect(RuleChange.json(end.write!) == #"[{"op":"insert_rule","section":"rules","value":{"to":"new"}}]"#)
    }

    @Test func moves() {
        let (list, file) = sample()
        // c to the top.
        let m = RuleChange.move(list, file: file, from: 3, to: 0)!
        #expect(
            RuleChange.json(m.write!)
                == #"[{"op":"remove_rule","rule":"c","section":"rules"},{"before":"a","op":"insert_rule","section":"rules","value":{"name":"c","to":"z"}}]"#)
        // a to the end: after removing a, the file anchor is none.
        let e = RuleChange.move(list, file: file, from: 0, to: 3)!
        #expect(RuleChange.json(e.write!).hasSuffix(#"{"op":"insert_rule","section":"rules","value":{"name":"a","to":"x"}}]"#))
        // a below b: in the list without a, position 2 is c; in the file b is at 0 then.
        let b = RuleChange.move(list, file: file, from: 0, to: 2)!
        #expect(RuleChange.json(b.write!).contains(#"{"before":"c","op":"insert_rule""#))
        // Temporary rules stay where their modification put them.
        #expect(RuleChange.move(list, file: file, from: 1, to: 3) == nil)
    }
}

@MainActor @Suite struct RuleEditingModelTests {
    func page() async -> (SampleKernel, WindowModel, RulesModel) {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        _ = await until { store.runtime != nil }
        let model = WindowModel(store: store)
        model.attach()
        model.page = .rules
        let rules = model.rules!
        _ = await until { rules.list.count == 10 }
        return (kernel, model, rules)
    }

    @Test func changeOneHostUsesAnExpiringExceptionAndOffersVerification() async throws {
        let (kernel, model, rules) = await page()
        defer { model.detach() }
        rules.search = "www.example.com"
        try #require(await until { rules.matchedIndex == 1 })
        rules.beginDestination()
        #expect(rules.editing?.kind == .new(at: 0))
        rules.editing?.draft.outbound = "direct"
        try #require(await until { rules.preview != nil })
        rules.commit()
        #expect(await until { rules.verifySince != nil })
        let add = try #require(kernel.sent.last { $0.method == Methods.overlayAdd.name })
        let overlay = try JSONDecoder().decode(NewOverlay.self, from: Data(add.params.utf8))
        #expect(overlay.note == "+ #1 → direct")
        #expect(add.params.contains("www.example.com") && add.params.contains(#""expires_in_ms":3600000"#))
        #expect(!add.params.contains("domain_suffix") && !kernel.calls.contains(Methods.configWrite.name))
    }

    @Test func changeEventDuringReloadDoesNotLeaveTheNextEditorOnTheOldVersion() async {
        let connection = DelayedReply()
        let rules = RulesModel(store: KernelStore(connection: connection))
        await connection.holdNext(Methods.configGet.name)
        let fromWrite = Task { await rules.loadConfig() }
        await connection.waitForRead()
        await connection.holdNext(Methods.configGet.name)
        let fromEvent = Task { await rules.loadConfig() }
        await connection.waitForRead()
        await connection.release()
        await fromWrite.value
        #expect(!rules.list.isEmpty)
        rules.beginEdit(1)
        await connection.release()
        await fromEvent.value
        #expect(rules.editing != nil && !rules.stale)
    }

    @Test func changedConfigurationInvalidatesBothRuleAndSetPreviews() async throws {
        let (kernel, model, rules) = await page()
        defer { model.detach() }
        rules.beginEdit(1)
        rules.editing?.draft.outbound = "direct"
        try #require(await until { rules.preview != nil })
        let editor = RuleSetEditor(model: rules)
        await editor.load()
        try #require(editor.ready)
        editor.draft.name = "media"
        editor.draft.url = "https://example.com/media.srs"
        var view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        view.generation += 1
        if case .object(var fields) = view.config {
            fields["rules"] = .array(Array(Profile.rules(view.config).dropFirst()))
            view.config = .object(fields)
        }
        kernel.respond(Methods.configGet.name, with: view)
        await rules.loadConfig()
        rules.commit()
        var plan = try #require(kernel.response(Methods.configPlan.name, as: Preview.self))
        plan.baseGeneration = view.generation
        kernel.respond(Methods.configPlan.name, with: plan)
        await editor.save()
        #expect(!editor.done)
        #expect(rules.stale && editor.error != nil && !kernel.calls.contains(Methods.configWrite.name))
    }

    /// The file of a followed configuration has none of its rule sets, which are the other device's.
    @Test func aFollowedConfigurationShowsItsRuleSets() async throws {
        let kernel = SampleKernel()
        kernel.showPhone(host: .connected)
        kernel.showFollow(.current)
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.followed && store.follow != nil })
        let model = WindowModel(store: store)
        model.attach()
        defer { model.detach() }
        model.page = .rules
        let rules = try #require(model.rules)
        try #require(await until { rules.setsLoaded && !rules.ruleSets.isEmpty })
        let set = try #require(rules.ruleSets.first { $0.type == .remote })
        rules.openSet(set.name)
        let editor = try #require(rules.setEditor)
        #expect(await until { editor.ready })
        #expect(editor.error == nil && editor.draft.name == set.name && !editor.draft.url.isEmpty && !rules.writes)
    }

    @Test func localSetCanMoveOnlineWithoutLosingOtherOptions() async throws {
        let (kernel, model, rules) = await page()
        defer { model.detach() }
        let editor = RuleSetEditor(model: rules)
        await editor.load()
        editor.draft = RuleSetDraft(.object(["name": .string("media"), "path": .string("media.srs"),
                                             "type": .string("local"), "extension": .bool(true)]))
        editor.draft.remote = true
        editor.draft.url = "https://example.com/media.srs"
        await editor.save()
        try #require(editor.done)
        let write = try #require(kernel.sent.last { $0.method == Methods.configWrite.name })
        let request = try JSONDecoder().decode(WritePatch.self, from: Data(write.params.utf8))
        let patch = try #require(request.patch)
        #expect(patch.contains("extension") && patch.contains("rule_sets") && !patch.contains("path"))
        let checks = try kernel.sent.prefix { $0.method != Methods.configWrite.name }
            .filter { $0.method == Methods.configPlan.name }
            .map { try JSONDecoder().decode(PlanRequest.self, from: Data($0.params.utf8)) }
        #expect(checks.contains { $0.target == .write && $0.variant == .patch(patch) })
    }

    @Test func editPreviewsAndWrites() async {
        let (kernel, model, rules) = await page()
        rules.beginEdit(1)
        let e = try! #require(rules.editing)
        #expect(e.mode == .write && rules.change(e) == nil, "nothing changed yet")
        rules.editing?.draft.outbound = "direct"
        rules.schedulePreview()
        #expect(await until { rules.preview != nil })
        let changed = rules.preview?.changed ?? []
        #expect(!changed.isEmpty && changed.allSatisfy {
            $0.domain?.hasSuffix(".example.com") == true && $0.before.outbound == "proxy" && $0.after.outbound == "direct"
        })
        #expect(kernel.sent.last { $0.method == "route.preview" }?.params.contains(#""target":"write""#) == true)
        rules.commit()
        #expect(await until { kernel.calls.contains("config.write") && rules.editing == nil })
        let write = try! #require(kernel.sent.last { $0.method == "config.write" })
        #expect(write.params.contains(#"replace_rule"#) && write.params.contains(#"\"rule\":\"example sites\""#))
        model.detach()
    }

    @Test func temporaryRulesCanOnlyBeTemporary() async {
        let (kernel, model, rules) = await page()
        rules.beginEdit(9)
        rules.editing?.draft.outbound = "proxy"
        let e = try! #require(rules.editing)
        #expect(!rules.writable(e))
        rules.editing?.duration = .halfHour
        try! #require(await until { rules.preview != nil })
        rules.commit()
        #expect(await until { kernel.calls.contains("overlay.add") })
        let add = try! #require(kernel.sent.last { $0.method == "overlay.add" })
        #expect(add.params.contains(#""expires_in_ms":1800000"#))
        model.detach()
    }

    @Test func toggleDeleteAndMove() async {
        let (kernel, model, rules) = await page()
        rules.setEnabled(rules.list[7], true)
        #expect(await until { kernel.sent.contains { $0.method == "config.write" && !$0.params.contains("disabled") } })
        rules.remove(rules.list[2], mode: .temporary, duration: .hour)
        #expect(await until { kernel.sent.contains { $0.method == "overlay.add" && $0.params.contains("remove_rule") } })
        rules.beginMove(from: 4, to: 0)
        let e = try! #require(rules.editing)
        #expect(rules.change(e)?.write != nil)
        rules.beginMove(from: 9, to: 0)
        #expect(rules.editing?.kind == .move(from: 4, to: 0), "a temporary rule does not move")
        rules.editing = nil
        rules.beginNew()
        #expect(rules.editing?.kind == .new(at: 10))
        model.detach()
    }
}
