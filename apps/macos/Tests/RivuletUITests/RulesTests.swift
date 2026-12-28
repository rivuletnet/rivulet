import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@Suite struct RuleTextTests {
    func json(_ text: String) -> JSONValue {
        try! JSONDecoder().decode(JSONValue.self, from: Data(text.utf8))
    }

    @Test func conditionsInWords() {
        #expect(RuleText.conditions(json(#"{"domain_suffix": ["claude.ai"], "to": "proxy"}"#)) == "域名后缀 claude.ai")
        #expect(RuleText.conditions(json(#"{"network": "udp", "port": 443, "to": "u"}"#)) == "端口 443，UDP")
        #expect(RuleText.conditions(json(#"{"mode": ["global", "direct"], "to": "x"}"#)) == "模式 全局、直连")
        #expect(RuleText.conditions(json(#"{"ip_is_private": false, "to": "x"}"#)) == "非私有地址")
        #expect(RuleText.conditions(json(#"{"network": ["udp"], "not": {"port": 53}, "to": "x"}"#)) == "UDP，不含端口 53")
        #expect(
            RuleText.conditions(json(#"{"rule_set": "cn", "not": {"any": [{"domain": "a.cn"}, {"port": 80}]}, "to": "x"}"#))
                == "规则集 cn，不含域名 a.cn、端口 80")
        #expect(RuleText.conditions(json(#"{"any": [{"port": 1}], "to": "x"}"#)) == "任一：端口 1")
        #expect(RuleText.conditions(json(#"{"to": "x"}"#)) == "所有连接")
    }

    @Test func targets() {
        #expect(RuleText.target(json(#"{"to": "proxy"}"#)) == "proxy")
        #expect(RuleText.target(json(#"{"action": "reject"}"#)) == "拦截")
        #expect(RuleText.target(json(#"{"action": "reject", "method": "drop"}"#)) == "丢弃")
    }

    @Test func searchAsDestination() {
        #expect(RuleText.destination("example.com") == "example.com:443")
        #expect(RuleText.destination("http://example.com/path") == "example.com:80")
        #expect(RuleText.destination("example.com:8080") == "example.com:8080")
        #expect(RuleText.destination("1.2.3.4") == "1.2.3.4:443")
        #expect(RuleText.destination("2001:db8::1") == "[2001:db8::1]:443")
        #expect(RuleText.destination("proxy") == nil)
        #expect(RuleText.destination("cn sites") == nil)
        #expect(RuleText.destination("1.2") == nil)
    }

    @Test func originsTellFileFromTemporary() {
        let a = json(#"{"name": "a", "to": "x"}"#)
        let b = json(#"{"name": "b", "to": "y"}"#)
        let t = json(#"{"name": "t", "domain": ["t.example"], "to": "direct"}"#)
        let file: JSONValue = .object(["rules": .array([a, b])])
        let effective: JSONValue = .object(["rules": .array([a, t, b])])
        let overlay = Overlay(
            createdAtMs: 0, id: 7, ops: .array([.object(["op": .string("insert_rule"), "section": .string("rules"), "value": t])]))
        let list = RuleOrigin.list(effective: effective, file: file, overlays: [overlay])
        #expect(list.map(\.fileIndex) == [0, nil, 1])
        #expect(list.map { $0.overlay?.id } == [nil, 7, nil])
        // Equal rules pair up in order.
        let twice: JSONValue = .object(["rules": .array([a, a])])
        #expect(RuleOrigin.list(effective: twice, file: twice, overlays: []).map(\.fileIndex) == [0, 1])
    }

    @Test func ruleSetStates() {
        let now = Date(timeIntervalSince1970: 1_000_000)
        let nowMs: UInt64 = 1_000_000_000
        let failed = RuleSetStatus(
            entries: 1, error: "timeout", format: "binary", name: "ads", nextUpdateMs: nowMs + 600_000, result: .failed, source: "u",
            type: .remote, updatedAtMs: nowMs - 7_200_000)
        // From a kernel without codes: the kind from the event, else the kernel's words.
        let v = RuleSetText.view(failed, now: now, errorKind: .timeout)
        #expect(v.status == "更新失败：下载超时，用 2 小时前的内容\ntimeout")
        #expect(v.tone == .danger && v.next == "下次检查 10 分钟后")
        #expect(v.short == "更新失败：下载超时" && v.detail == "用 2 小时前的内容")
        #expect(RuleSetText.view(failed, now: now).short == "更新失败：timeout")
        // With a code, its words and parameters.
        var coded = failed
        coded.error = "download timed out after 30s"
        coded.code = .downloadTimeout
        coded.params = ["timeout_ms": .number(30_000)]
        #expect(RuleSetText.view(coded, now: now, errorKind: .tls).short == "更新失败：下载超时 · 30 s")
        #expect(RuleSetText.view(coded, now: now).status == "更新失败：下载超时 · 30 s，用 2 小时前的内容\ndownload timed out after 30s")
        let local = RuleSetStatus(
            entries: 3, format: "source", items: RuleSetItems(domain: 1200, domainKeyword: 0, domainRegex: 0, domainSuffix: 0, ipCidr: 2, sourceIpCidr: 0),
            name: "lan", source: "f", type: .local)
        #expect(RuleSetText.view(local, now: now).entries == "1,200 个域名 · 2 个 IP 段")
        #expect(RuleSetText.view(local, now: now).next == nil)
    }
}

@MainActor @Suite struct RulesModelTests {
    @Test func inferredRouteDoesNotSelectTheDefault() {
        func explain(_ inferred: Bool) -> Explanation {
            var decision: [String: JSONValue] = ["rule": .null]
            if inferred { decision["inferred"] = .string("local") }
            return Explanation(record: .object(["trace": .object(["decision": .object(decision)])]), rules: [])
        }
        #expect(explain(false).usedDefault)
        #expect(!explain(true).usedDefault)
        #expect(explain(true).matched?.index == nil)
    }

    @Test func refreshedCountsFollowNamesAndKeepUnnamedPositions() async throws {
        let kernel = SampleKernel()
        let rules = RulesModel(store: KernelStore(connection: kernel))
        await rules.loadConfig()
        let named = try #require(rules.list.first { $0.name != nil })
        let unnamed = try #require(rules.list.first { $0.name == nil })
        let mixed = RouteHits(final: .init(hits: 6), rules: [
            .init(hits: 8, index: UInt64(unnamed.index), name: named.name),
            .init(hits: 11, index: UInt64(unnamed.index)),
        ])
        kernel.respond(Methods.routeHits.name, with: mixed)
        await rules.loadHits()
        #expect(rules.topHits == 11)
        #expect(rules.hit(named)?.hits == 8)
        #expect(rules.hit(unnamed)?.hits == 11)
        kernel.respond(Methods.routeHits.name, with: RouteHits(final: .init(hits: 4), rules: []))
        await rules.loadHits()
        #expect(rules.topHits == 4)
        #expect(rules.hit(named) == nil && rules.hit(unnamed) == nil)
    }

    @Test func onlyExplicitResolutionContinuesAPendingSearch() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.isRead })
        let rules = RulesModel(store: store)
        // Supply the two kernel records instead of routing through the sample's rules.
        kernel.respond(Methods.configGet.name, with: nil)
        func reply(_ json: String) throws {
            kernel.respond(Methods.routeExplain.name, with: try JSONDecoder().decode(JSONValue.self, from: Data(json.utf8)))
        }
        try reply(#"{"pending":"resolve","trace":{"events":[{"event":"requested","rule":0,"need":"resolve"}]}}"#)
        rules.search = "example.org"
        try #require(await until { rules.needsResolution })
        #expect(rules.explanation?.rows.last?.result == .pending)
        try reply(#"{"route":{"outbound":"direct"},"trace":{"events":[{"event":"requested","rule":0,"need":"resolve"},{"event":"rule","rule":0,"result":"matched"}]}}"#)
        rules.resolveSearch()
        rules.resolveSearch()
        try #require(await until { rules.matchedIndex == 0 })
        #expect(rules.explanation?.verdict == .route(outbound: "direct", chain: []))
        #expect(rules.explanation?.rows.map(\.result) == [.matched])
        rules.search = "example.net"
        try #require(await until { rules.matchedIndex == 0 })
        let calls = try kernel.sent.filter { $0.method == Methods.routeExplain.name }.map {
            try JSONDecoder().decode(Explain.self, from: Data($0.params.utf8))
        }
        #expect(calls.map(\.resolve) == [false, true, false])
    }

    /// A rule by address stops the search, and may well take the name: one for the name goes before it.
    @Test func aRuleForAnUnresolvedNameGoesBeforeTheOneThatWaits() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.isRead })
        let rules = RulesModel(store: store)
        await rules.load()
        try #require(rules.list.count > 3)
        // Supply the kernel's record instead of routing through the sample's rules.
        kernel.respond(Methods.configGet.name, with: nil)
        let record = #"{"pending":"resolve","trace":{"decision":null,"events":[{"event":"rule","rule":0,"result":"missed"},{"event":"requested","rule":1,"need":"resolve"}]}}"#
        let pending = try JSONDecoder().decode(JSONValue.self, from: Data(record.utf8))
        kernel.respond(Methods.routeExplain.name, with: pending)
        rules.search = "example.org"
        try #require(await until { rules.needsResolution })
        #expect(rules.matchedIndex == nil && rules.explanation?.usedDefault == false)
        rules.addDestination()
        #expect(rules.editing?.kind == .new(at: 1) && rules.adding?.natural == 1)
        let explained = Explanation(record: pending, rules: rules.list.map(\.rule))
        #expect(explained.position == .before(1))
        #expect(explained.reason?.hasSuffix("：要解析域名才能判断，解释到这里为止") == true)
    }

    /// As the kernel: a rule by address stops at a name, not at an address or past a rule that matches.
    @Test func theSampleAsksForTheAddressOfAName() async throws {
        let kernel = SampleKernel()
        kernel.showRules(.notes)
        func verdict(_ target: String, resolve: Bool = false) async throws -> Explanation.Verdict? {
            let record = try await kernel.call(Methods.routeExplain, Explain(variant: .destination(target), resolve: resolve))
            return Explanation(record: record, rules: []).verdict
        }
        #expect(try await verdict("www.example.net") == .pending(need: "resolve"))
        #expect(try await verdict("www.example.net", resolve: true) == .route(outbound: "tokyo-naive", chain: ["proxy", "tokyo-naive"]))
        #expect(try await verdict("app.corp.example.com") == .route(outbound: "wg", chain: ["wg"]))
        #expect(try await verdict("203.0.113.9") == .route(outbound: "tokyo-naive", chain: ["proxy", "tokyo-naive"]))
    }

    @Test func loadsWhileShownAndSearches() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.runtime != nil })
        let model = WindowModel(store: store)
        model.attach()
        #expect(model.rules == nil)
        model.page = .rules
        let rules = try! #require(model.rules)
        #expect(await until { rules.list.count == 10 && !rules.ruleSets.isEmpty && rules.hits != nil && !rules.shadowed.isEmpty })
        #expect(rules.list.last?.overlay?.id == 3)
        #expect(rules.shadowed[8]?.shadowedBy == 1)
        #expect(rules.hit(rules.list[4])?.hits == 9_532)
        rules.search = "udp"
        #expect(rules.destination == nil && rules.visible.map(\.index) == [5])
        rules.search = "www.example.com"
        #expect(rules.visible.count == 10)
        #expect(await until { rules.matchedIndex == 1 && rules.inSets?.matches.first?.name == "cn" })
        rules.revoke(rules.list[9])
        #expect(await until { kernel.calls.contains("overlay.remove") })
        rules.update(["ads"])
        #expect(await until { kernel.calls.contains("rule_set.update") })
        model.page = .overview
        #expect(model.rules == nil)
        model.detach()
    }
}

@Suite struct RuleFindingTests {
    private func finding(_ level: FindingLevel, by: UInt64? = nil, name: String? = nil) -> RuleFinding {
        RuleFinding(level: level, message: "", policy: "route", rule: 7, shadowedBy: by, shadowedByName: name)
    }

    @Test func aRuleForAddressesIsNotCalledOneThatNeverMatches() {
        let hint = finding(.hint)
        #expect(!RuleText.neverMatches(hint) && RuleText.finding(hint) == "只对直接用 IP 访问的连接有效")
        #expect(RuleText.neverMatches(finding(.warning)) && RuleText.finding(finding(.warning)) == "不会命中")
        #expect(RuleText.finding(finding(.warning, by: 1, name: "ads")) == "被第 2 条「ads」挡住")
    }
}

@Suite struct RuleTitleTests {
    @Test func anUnnamedRuleIsCalledByItsConditions() {
        let named: JSONValue = .object(["name": .string("ads"), "domain_suffix": .array([.string("ads.example")]), "to": .string("block")])
        let unnamed: JSONValue = .object(["network": .string("udp"), "to": .string("proxy")])
        #expect(RuleText.title(named) == "ads")
        #expect(RuleText.title(unnamed) == "UDP")
        #expect(RuleText.title(unnamed, index: 5) == "规则 6 · UDP")
        // The kernel's reasons count from 1; only an unnamed rule's number is taken.
        #expect(unnamedRule("rule 4") == 4)
        #expect(unnamedRule("rule 12 (ads)") == nil && unnamedRule("rule 2 (ads)") == nil && unnamedRule("final") == nil)
    }
}
