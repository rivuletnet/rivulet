import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI
@testable import RivuletViews

@MainActor @Suite struct DiagnoseTests {
    @Test func rowsSayEachStepInAFewWords() {
        let d = SampleKernel.diagnosis(now: Date())
        let rows = DiagnoseRow.rows(d)
        #expect(rows.map(\.step) == [.capture, .dns, .route, .probe, .events])
        #expect(rows[0].value == "TUN" && rows[0].state == .ok)
        #expect(rows[1].value == "93.184.215.14、2606:2800:21f:cb07:6820:80da:af6b:8b2c · cloudflare")
        #expect(rows[1].details.map(\.label).prefix(2) == ["A", "AAAA"])
        #expect(rows[1].details[1].value.hasSuffix("cloudflare · 缓存"))
        #expect(rows[2].value == "#2 example sites → proxy → tokyo-naive")
        #expect(rows[2].details.contains { $0.label == "链路" && $0.value == "proxy › tokyo-naive" })
        #expect(rows[3].value == "已连接 · TLS" && rows[3].elapsed == "412 ms")
        #expect(rows[0].elapsed == "1.8 ms" && rows[2].elapsed == "0.2 ms")
        #expect(rows[3].details.contains { $0.label == "解析" && $0.value == "3.4 ms" })
        #expect(rows[3].details.contains { $0.label == "前提" })
        // An error among the events is worth a look.
        #expect(rows[4].value == "8 条 · 2 条出错" && rows[4].state == .warning)
    }

    @Test func failuresAndSkipsShow() {
        var d = SampleKernel.diagnosis(now: Date())
        d.dns = DiagnoseStep2(assumptions: [], elapsedMs: 5000, failure: DiagnoseFailure(class: .timeout, message: "lookup timed out"))
        d.probe = DiagnoseStep4(assumptions: [], code: .diagnoseIpTarget, elapsedMs: 0, params: [:], skipped: "target is an IP address")
        d.capture = DiagnoseStep(assumptions: [], elapsedMs: 1, result: SampleKernel.capture(desired: SampleKernel.tunOnly, actual: CaptureActual(systemProxy: false, tun: false)))
        let rows = DiagnoseRow.rows(d)
        #expect(rows[0].state == .warning && rows[0].value.hasPrefix("TUN · "))
        // From a kernel without codes: the class, and the kernel's words.
        #expect(rows[1].state == .failed && rows[1].details.first == DiagnoseRow.Detail(label: "超时", value: "lookup timed out"))
        #expect(rows[1].value == "超时")
        #expect(rows[3].state == .skipped && rows[3].value == "跳过")
        #expect(rows[3].details.first == DiagnoseRow.Detail(label: "跳过", value: "目标是 IP", help: "target is an IP address"))
        // With a code: its words and parameters, the English for the tooltip.
        d.dns = DiagnoseStep2(
            assumptions: [], elapsedMs: 5000,
            failure: DiagnoseFailure(class: .timeout, code: .dnsTimeout, message: "lookup timed out", params: ["timeout_ms": .number(5000)]))
        let coded = DiagnoseRow.rows(d)
        #expect(coded[1].value == "DNS 超时 · 5 s")
        #expect(coded[1].details.first == DiagnoseRow.Detail(label: "超时", value: "DNS 超时 · 5 s", help: "lookup timed out"))
        // Without microseconds, whole milliseconds as the kernel gives them.
        #expect(rows[1].elapsed == "5000 ms")
    }

    @Test func aConnectionWhoseHandshakeFailedIsNotCalledConnected() throws {
        var d = SampleKernel.diagnosis(now: Date())
        var reached = try #require(d.probe.result)
        reached.tcpConnected = true
        reached.tlsHandshake = false
        d.probe.result = reached
        #expect(DiagnoseRow.rows(d)[3].value == "已连接")
        d.probe.failure = DiagnoseFailure(class: .handshake, message: "tls: bad certificate")
        let failed = DiagnoseRow.rows(d)[3]
        #expect(failed.state == .failed && failed.value == "握手失败")
    }

    @Test func aTestAnswersInOneLine() {
        var d = SampleKernel.diagnosis(now: Date())
        let found = DiagnoseVerdict(d)
        #expect(found.text == "能打开 342 ms，最慢的是到网站")
        #expect(found.state == .ok && found.way?.outbound == "tokyo-naive")
        d.probe.result?.way = nil
        d.probe.result?.tlsHandshake = false
        #expect(DiagnoseVerdict(d).text == "能连上")
        d.probe.failure = DiagnoseFailure(class: .handshake, message: "tls: bad certificate")
        #expect(DiagnoseVerdict(d).state == .failed)
        #expect(DiagnoseVerdict(d).text == "打不开 · 握手失败")
        d.route.result?.reject = .default
        #expect(DiagnoseVerdict(d).text == "被拦截")
    }

    @Test func captureChangesReadAsTheSwitchDoes() {
        func event(_ code: ReasonCode?, _ capture: DiagnoseCaptureChange?) -> DiagnoseEvent {
            DiagnoseEvent(atMs: 0, capture: capture, code: code, generation: 1, kind: .captureChanged, message: "english", names: [], params: [:])
        }
        #expect(DiagnoseEventGroup.of(.captureChanged) == .capture)
        #expect(DiagnoseEventGroup.label(.captureChanged) == "接管变化")
        let mismatch = Reason(code: .captureTunIncomplete, params: ["interface": .string("utun9")])
        #expect(
            DiagnoseEventGroup.message(event(.captureExternalChange, DiagnoseCaptureChange(actual: CaptureActual(systemProxy: false, tun: false), desired: SampleKernel.tunOnly, mismatch: mismatch)))
                == "外部修改 · 想要 TUN · 实际 关 · TUN 不完整 · utun9")
        #expect(
            DiagnoseEventGroup.message(event(.captureChanged, DiagnoseCaptureChange(actual: CaptureActual(tun: true), desired: CaptureSettings(systemProxy: true, tun: true))))
                == "想要 系统代理和 TUN · 实际 无法读取")
        // From a kernel without the structured fields, as the kernel wrote it.
        #expect(DiagnoseEventGroup.message(event(nil, nil)) == "english")
    }

    @Test func eventsSayWhatAndWhy() {
        func event(_ kind: DiagnoseEventKind, _ code: ReasonCode?, _ params: [String: JSONValue] = [:], tags: [String] = [], name: String? = nil)
            -> DiagnoseEvent
        {
            DiagnoseEvent(atMs: 0, code: code, domain: name, generation: 1, kind: kind, message: "english", names: tags, params: params)
        }
        #expect(
            DiagnoseEventGroup.message(event(.dnsFailed, .dnsTimeout, ["timeout_ms": .number(5000)], name: "a.example"))
                == "a.example · DNS 超时 · 5 s")
        #expect(DiagnoseEventGroup.message(event(.componentRebuilt, .componentConfigChanged, tags: ["hk"])) == "hk · 配置变化")
        #expect(DiagnoseEventGroup.message(event(.groupSwitched, .groupFailure, tags: ["auto", "a", "b"])) == "auto · a → b · 失败切换")
        #expect(DiagnoseEventGroup.message(event(.selectorChanged, nil, tags: ["proxy", "hk"])) == "proxy → hk")
        #expect(DiagnoseEventGroup.message(event(.latencyTested, nil, tags: ["hk"])) == "hk · english")
        #expect(
            DiagnoseEventGroup.message(event(.latencyTested, .latencyTimeout, ["stage": .string("tls"), "timeout_ms": .number(1500)], tags: ["hk"]))
                == "hk · 握手超时 · 1.5 s")
        // The label says it; the English is in the tooltip.
        #expect(DiagnoseEventGroup.message(event(.networkChanged, nil)).isEmpty)
        // A code this version does not know: the kernel's words.
        #expect(DiagnoseEventGroup.message(event(.componentError, .unknown("future.code"), tags: ["hk"])) == "english")
    }

    @Test func hostsAnswersNameTheLine() {
        let q = DiagnoseDnsQuery(
            addresses: ["10.0.0.1"], hosts: .object(["source": .string("system_hosts"), "lines": .array([.number(12)])]),
            queryType: "A", servers: [])
        #expect(DiagnoseRow.answerSource(q) == "hosts:12")
        let c = DiagnoseDnsQuery(addresses: [], hosts: .object(["source": .string("dns.hosts")]), queryType: "A", servers: [])
        #expect(DiagnoseRow.answerSource(c) == "dns.hosts")
    }

    @Test func runsAndFiltersTheTimeline() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.runtime != nil })
        let model = DiagnoseModel(store: store)
        #expect(!model.canRun)
        model.target = " www.example.com "
        model.network = .udp
        model.run()
        #expect(await until { model.result != nil })
        let sent = try #require(kernel.sent.last { $0.method == "diagnose.run" })
        #expect(sent.params.contains("\"target\":\"www.example.com\"") && sent.params.contains("\"network\":\"udp\""))
        // Newest first; the filter keeps only its groups.
        #expect(model.events.first?.kind == .dnsFailed)
        #expect(model.eventGroups == [.network, .capture, .outbound, .group, .dns])
        model.eventFilter = [.network]
        #expect(model.events.map(\.kind) == [.networkChanged])
        model.eventFilter = [.capture]
        #expect(model.events.map(\.kind) == [.captureChanged, .captureChanged])
    }
}

@MainActor @Suite struct CleaningTests {
    @Test func stepsReadEditAndWriteBack() throws {
        let steps = Cleaning.steps(SampleKernel.sampleSource)
        #expect(steps.count == 4)
        #expect(steps[0] == .exclude("倍率|x[2-9]") && steps[2] == .dedupe(true) && steps[3] == .sort(.name))
        var draft = steps.map(CleaningStep.init)
        #expect(draft.map(\.step) == steps)
        draft[0].pattern = ""
        #expect(draft[0].problem != nil)
        draft.remove(at: 0)
        let config: JSONValue = .object(["subscriptions": .array([SampleKernel.sampleSource])])
        let next = try #require(Cleaning.replacing(draft.map(\.step), of: "airport", in: config))
        #expect(Cleaning.steps(Cleaning.source("airport", in: next)) == Array(steps.dropFirst()))
        // No steps: the field goes.
        let none = try #require(Cleaning.replacing([], of: "airport", in: config))
        #expect(Cleaning.source("airport", in: none)?["process"] == nil)
        #expect(Cleaning.replacing([], of: "other", in: config) == nil)
    }

    @Test func effectsFollowTheStepsUntilEdited() {
        let saved = Cleaning.steps(SampleKernel.sampleSource)
        let effects = SampleKernel.sourceStatus(now: Date()).process ?? []
        var draft = saved.map(CleaningStep.init)
        #expect(Cleaning.effects(saved: saved, draft: draft, effects: effects).compactMap { $0 }.count == 4)
        #expect(Cleaning.effect(effects[0]) == "去掉 3")
        #expect(Cleaning.effect(effects[1]) == "改名 3")
        #expect(Cleaning.effect(effects[3]) == "移动 2")
        #expect(Cleaning.renamed(effects[1]).first == NameChange(after: "HK 01", before: "🇭🇰 香港 01"))
        // Editing the second step leaves the first's effect and drops the rest.
        draft[1].renames[0].replace = "香港"
        let shown = Cleaning.effects(saved: saved, draft: draft, effects: effects)
        #expect(shown[0] != nil && shown[1] == nil && shown[3] == nil)
    }

    @Test func previewFollowsEachEdit() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.runtime != nil && store.summary.subscriptions == ["airport"] })
        let window = WindowModel(store: store)
        window.attach()
        window.page = .nodes
        let model = try #require(window.nodes)
        #expect(await until { model.status("airport") != nil && model.effective != .null })
        model.selection = "airport"
        // The sample's own steps give what `subscription.list` says.
        #expect(try SampleKernel.process(Cleaning.steps(SampleKernel.sampleSource)).effects == SampleKernel.sourceStatus(now: Date()).process)
        // A step not complete yet is left out of the preview, and those after it.
        model.cleaning.insert(CleaningStep(kind: .include), at: 0)
        #expect(await until { model.preview?.steps == [] })
        model.cleaning[0].pattern = "香港"
        #expect(await until { model.preview?.steps.count == 5 })
        #expect(model.effects("airport").first.flatMap { $0 }.map(Cleaning.effect) == "去掉 7")
        // A pattern the kernel refuses says why.
        model.cleaning[0].pattern = "("
        #expect(await until { model.previewError != nil })
        model.resetCleaning()
        #expect(model.preview == nil && model.previewError == nil)
        window.detach()
    }

    @Test func quotaLeft() throws {
        let q = try #require(Cleaning.quota(SampleKernel.sourceStatus(now: Date()).userinfo))
        #expect(q.line.hasPrefix("剩余 136 GB · 到期 "))
        // As the panel of the provider counts it.
        let left = try #require(Cleaning.allowance(UserInfo(download: 50 << 30, total: 200 << 30)))
        #expect(left.remaining == "150 GB" && left.total == "200 GB" && left.fraction == 0.75)
        #expect([1000, 1024].map { Format.plan($0 << 30) } == ["1000 GB", "1.00 TB"])
        #expect(abs(q.used - 0.32) < 0.001)
        #expect(Cleaning.quota(UserInfo()) == nil)
        #expect(Cleaning.allowance(UserInfo(download: .max, total: 20, upload: 30))?.fraction == 0)
        #expect(Cleaning.allowance(UserInfo(total: 0)) == nil)
        #expect(Cleaning.expiry(UserInfo(expire: 1_801_234_567)) != nil)
        #expect(Cleaning.expiry(UserInfo(expire: .max)) == nil)
    }

    /// The nodes that failed all week are dropped the way any other is: as a step to look at first.
    @Test func whatFailedAllWeekBecomesACleaningStep() async throws {
        let store = KernelStore(connection: SampleKernel())
        store.start()
        #expect(await until { store.runtime != nil && store.summary.subscriptions == ["airport"] })
        let window = WindowModel(store: store)
        window.attach()
        window.page = .nodes
        let model = try #require(window.nodes)
        #expect(await until { model.status("airport") != nil && model.effective != .null })
        await model.loadFailing(of: "elsewhere")
        #expect(model.failing.isEmpty)
        await model.loadFailing(of: "airport")
        #expect(model.failing["airport"]?.nodes == ["airport/US 01"])
        for _ in 0..<2 {
            model.cleanFailing(of: "airport")
            #expect(model.source == "airport" && model.sourceTab == .cleaning && model.cleaningEdited)
            #expect(model.cleaning.count == 5 && model.cleaning.last?.step == .exclude("^US 01$"))
        }
    }

    @Test func nodesPageListsSourcesAndWritesCleaning() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.runtime != nil && store.summary.subscriptions == ["airport"] })
        let window = WindowModel(store: store)
        window.attach()
        window.page = .nodes
        let model = try #require(window.nodes)
        #expect(await until { model.status("airport") != nil && model.effective != .null })
        model.selection = "airport"
        #expect(model.source == "airport" && model.editing == nil)
        #expect(model.cleaning.count == 4 && !model.cleaningEdited)
        model.cleaning.append(CleaningStep(kind: .include))
        model.cleaning[4].pattern = "HK|JP"
        #expect(model.cleaningEdited)
        // The kernel previews the edited steps without writing them.
        #expect(await until { model.preview?.steps.count == 5 })
        let previewed = try #require(kernel.sent.last { $0.method == "subscription.preview" })
        #expect(previewed.params.contains("\"name\":\"airport\""))
        #expect(model.effects("airport").compactMap { $0 }.count == 5)
        #expect(model.effects("airport")[4].map(Cleaning.effect) == "去掉 2")
        #expect(!kernel.calls.contains("config.write"))
        model.saveCleaning()
        #expect(await until { kernel.calls.contains("config.write") })
        let write = try #require(kernel.sent.last { $0.method == "config.write" })
        let patch = try #require(JSONDecoder().decode(JSONValue.self, from: Data(write.params.utf8))["patch"]?.stringValue)
        let ops = try JSONDecoder().decode(JSONValue.self, from: Data(patch.utf8)).arrayValue ?? []
        #expect(ops.count == 1 && ops[0]["op"] == .string("upsert") && ops[0]["section"] == .string("subscriptions") && ops[0]["name"] == .string("airport"))
        #expect(Cleaning.steps(ops[0]["value"]).last == .include("HK|JP"))
        model.updateSource("airport")
        #expect(await until { kernel.calls.contains("subscription.update") && model.updating.isEmpty })
        window.detach()
    }
}
