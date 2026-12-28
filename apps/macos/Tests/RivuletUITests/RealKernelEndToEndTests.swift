import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

/// Each test is run with a fresh kernel and fixture directory by Tests/e2e-real-kernel.sh.
private let fixturePath = ProcessInfo.processInfo.environment["RIVULET_E2E_FIXTURES"]

@MainActor @Suite(.enabled(if: e2eSocket != nil && fixturePath != nil, "run Tests/e2e-real-kernel.sh"), .serialized)
struct RealKernelEndToEndTests {
    @Test func captureSwitchAndRestore() async throws {
        try await withKernel { store, observer, _ in
            let socketState = try await observer.call(Methods.captureGet)
            #expect(socketState.actual == CaptureActual(systemProxy: false, tun: true))
            _ = try await switchCapture(tun: false, store, observer)
            let proxy = try await switchCapture(systemProxy: true, store, observer)
            #expect(proxy.systemProxy?.owned == true)
            #expect(proxy.systemProxy?.http.port == 17890)
            let service = try #require(proxy.systemProxy?.services.first?.name)
            let setup = Process()
            setup.executableURL = URL(fileURLWithPath: "/usr/bin/sudo")
            setup.arguments = ["-A", "/usr/sbin/networksetup", "-setwebproxystate", service, "off"]
            try setup.run()
            setup.waitUntilExit()
            try #require(setup.terminationStatus == 0)

            // There is no refresh or second app action between the OS change and this assertion.
            try #require(await until(.seconds(12)) { store.captureExternal && store.capture?.systemProxy?.http.enabled == false })
            let changed = try await observer.call(Methods.captureGet)
            try evidence("external capture readback", changed)
            #expect(changed.code == .captureProxyMismatch)
            #expect(store.captureLook?.tag == "外部修改")
            #expect(store.captureLook?.reason == "系统代理不一致")
            #expect(store.captureLook?.matches == false)

            let report = try await diagnose("127.0.0.1:17880", store)
            let event = try #require(report.events.first { $0.kind == .captureChanged && $0.code == .captureExternalChange })
            let timeline = DiagnoseEventGroup.message(event)
            try evidence("external capture timeline event", event)
            print("external capture timeline text: \(timeline)")
            #expect(timeline == "外部修改 · 想要 系统代理 · 实际 关 · 系统代理不一致")

            store.restoreCapture()
            try #require(await until(.seconds(12)) { !store.captureBusy }, Comment(rawValue: store.actionError ?? "restore in progress"))
            let restored = try await observer.call(Methods.captureGet)
            try evidence("restored capture", restored)
            #expect(restored.actual == CaptureActual(systemProxy: true, tun: false) && restored.systemProxy?.owned == true)
            #expect(store.captureLook?.matches == true)

            // Both on, then each off on its own.
            let both = try await switchCapture(tun: true, store, observer)
            #expect(both.tun?.interfacePresent == true && both.systemProxy?.owned == true)
            #expect(both.tun?.routesPresent == ["198.51.100.0/24"])
            let tun = try await switchCapture(systemProxy: false, store, observer)
            #expect(tun.tun?.interfacePresent == true && tun.systemProxy?.owned == false)
            let off = try await switchCapture(tun: false, store, observer)
            #expect(off.tun == nil)
        }
    }

    @Test func captureTunShutdown() async throws {
        try await withKernel { store, observer, _ in
            let tun = try await switchCapture(tun: true, store, observer)
            #expect(tun.tun?.interfacePresent == true)
            #expect(tun.tun?.routesPresent == ["198.51.100.0/24"])
        }
    }

    @Test func captureProxyShutdown() async throws {
        try await withKernel { store, observer, _ in
            // The runner checks the proxy settings after terminating an active kernel, with
            // TUN on as well.
            let proxy = try await switchCapture(systemProxy: true, store, observer)
            #expect(proxy.systemProxy?.owned == true)
            #expect(proxy.systemProxy?.http.port == 17890)
        }
    }

    @Test func diagnosesRealRoutes() async throws {
        try await withKernel { store, _, _ in
            let reachable = try await diagnose("127.0.0.1:17880", store)
            #expect(reachable.result?.probe.result?.tcpConnected == true)
            #expect(reachable.rows.first { $0.step == .probe }?.value == "已连接")
            #expect(reachable.result?.dns.code == .diagnoseIpTarget)
            #expect(reachable.rows.first { $0.step == .dns }?.details.contains { $0.value == "目标是 IP" } == true)

            let fixed = try await diagnose("app-diagnose.test:17880", store)
            #expect(fixed.result?.dns.result?.queries.first?.hosts?["source"]?.stringValue == "dns.hosts")
            #expect(fixed.result?.probe.result?.tcpConnected == true)
            #expect(fixed.rows.first { $0.step == .dns }?.value == "127.0.0.1 · dns.hosts")

            let failed = try await diagnose("192.0.2.1:17999", store)
            #expect(failed.result?.route.result?.chain == ["offline-node"])
            #expect(failed.result?.probe.failure?.code == .diagnoseConnectNode)
            #expect(failed.rows.first { $0.step == .probe }?.value == "连不上节点")

            let rejected = try await diagnose("127.0.0.1:17998", store)
            #expect(rejected.result?.route.result?.ruleName == "deny test port")
            #expect(rejected.result?.route.failure?.code == .routeRuleRejected)
            #expect(rejected.rows.first { $0.step == .route }?.details.contains { $0.value == "规则拦截 · #1 deny test port" } == true)
            #expect(rejected.result?.probe.code == .diagnoseNoProbeOutbound)
            #expect(rejected.rows.first { $0.step == .probe }?.details.contains { $0.value == "没有可试的出站" } == true)
        }
    }

    @Test func importsClashWithComments() async throws {
        try await withKernel { store, observer, _ in
            let model = try await preview("profile.yaml", store)
            guard case .config(let result, let counts, let url) = model.preview else {
                Issue.record("expected Clash preview, got \(String(describing: model.preview))")
                return
            }
            #expect(url == address("profile.yaml"))
            #expect(result.format == .clash)
            #expect(model.title == "示例机场")
            print("Clash preview counts: \(counts)")
            #expect(counts.nodes == 1 && counts.groups == 1 && counts.sources == 0 && counts.rules == 1 && counts.skipped == 1)
            let skipped = result.report.items.filter { $0.status == .skipped }
            try evidence("Clash skipped items", skipped)
            try evidence("Clash geographic rules", result.report.geoRules)
            #expect(skipped.map(\.location) == ["/rules/1"])
            #expect(skipped.first?.code == .importGeoUnavailable)
            #expect(result.report.geoRules.first?.code == .importGeoUnavailable)
            let lines = ImportPlan.skippedLines(result)
            print("Clash skipped text: \(lines.map(\.reason))")
            #expect(lines.map(\.reason) == ["不能按来源地区匹配"])
            let before = try await observer.call(Methods.configGet).file
            #expect(before.text?.contains("offline-node") == true)
            try await apply(model)
            // A new configuration in use that follows the address; the old one stays as it was.
            let view = try await observer.call(Methods.configGet)
            #expect(view.file.path != before.path && view.file.config["managed"]?["url"]?.stringValue == address("profile.yaml"))
            #expect(view.file.profile == "示例机场")
            #expect(view.config["nodes"]?.arrayValue?.contains { $0["name"]?.stringValue == "Relay" } == true)
            let old = try String(contentsOfFile: try #require(before.path), encoding: .utf8)
            #expect(old == before.text)
        }
    }

    @Test func importsNodesOnlySubscription() async throws {
        try await withKernel { store, observer, _ in
            let model = try await preview("nodes.yaml", store)
            guard case .nodes(.source(let tag, let url), let count, let skipped) = model.preview else {
                Issue.record("expected nodes-only source preview, got \(String(describing: model.preview))")
                return
            }
            print("nodes-only preview: tag=\(tag) count=\(count) skipped=\(skipped.count) error=\(model.error ?? "none")")
            #expect(url == address("nodes.yaml"))
            #expect(count == 2 && skipped.isEmpty)
            let group = model.group
            try #require(!group.isEmpty)
            try await apply(model)
            let file = try await observer.call(Methods.configGet).file.config
            let written = try await configText(observer)
            print("nodes-only written file:\n\(written)")
            #expect(written.contains("// keep local settings") && written.contains("// keep latency test"))
            #expect(file["final"]?.stringValue == group)
            #expect(file["rules"]?.arrayValue?.first?["ip_is_private"] == .bool(true))
            #expect(Cleaning.source(tag, in: file)?["url"]?.stringValue == url)

            let nodes = NodesModel(store: store)
            #expect(await until(.seconds(10)) { store.summary.subscriptions.contains(tag) })
            await nodes.load()
            let status = try #require(nodes.status(tag))
            try evidence("imported subscription", status)
            #expect(status.nodes == 2)
        }
    }

    @Test func previewsAndSavesSourceCleaning() async throws {
        try await withKernel { store, observer, _ in
            let nodes = NodesModel(store: store)
            await nodes.load()
            let before = try #require(nodes.status("relay-source"))
            try evidence("subscription before cleaning", before)
            #expect(before.nodes == 2)
            nodes.selection = "relay-source"
            let original = try await configText(observer)
            let steps: [ProcessStep] = [.exclude("^Drop$"), .rename([RenameRule(pattern: "^Keep$", replace: "Renamed")])]
            nodes.cleaning = steps.map(CleaningStep.init)
            try #require(await until(.seconds(8)) { nodes.preview != nil || nodes.previewError != nil })
            let preview = try #require(nodes.preview, Comment(rawValue: nodes.previewError ?? "no preview"))
            try evidence("live cleaning effects", preview.effects)
            #expect(preview.steps == steps)
            #expect(preview.effects.map(Cleaning.effect) == ["去掉 1", "改名 1"])
            let savedBefore = try await configText(observer)
            #expect(savedBefore == original)
            let listed = try await observer.call(Methods.subscriptionList)
            #expect(listed.first { $0.name == "relay-source" } == before)
            nodes.saveCleaning()
            try #require(await until(.seconds(10)) { !nodes.savingCleaning })
            #expect(nodes.cleaningError == nil)
            let written = try await configText(observer)
            print("cleaned source written file:\n\(written)")
            #expect(written.contains("// keep local settings") && written.contains("// keep latency test"))
            #expect(nodes.savedSteps("relay-source") == steps)
            let after = try #require(nodes.status("relay-source"))
            try evidence("subscription after cleaning", after)
            #expect(after.nodes == 1 && after.process == preview.effects)
        }
    }

    @Test func switchesUpdatesAndTakesOverManagedConfig() async throws {
        try await withKernel { store, observer, fixtures in
            let model = try await preview("profile.yaml", store)
            try await apply(model)
            try #require(await until(.seconds(12)) { store.managed?.format == .clash && store.managed?.pending == nil })
            let managed = try #require(store.managed)
            try evidence("switched to managed", managed)
            #expect(managed.source == address("profile.yaml"))
            let file = try await observer.call(Methods.configGet).file.config
            #expect(ImportPlan.providerSections.allSatisfy { file[$0] == nil })

            let profile = fixtures.appending(path: "http/profile.yaml")
            let revised = try String(contentsOf: profile, encoding: .utf8).replacingOccurrences(of: "Relay", with: "Updated")
            try revised.write(to: profile, atomically: true, encoding: .utf8)
            store.updateManaged()
            try #require(await until(.seconds(12)) { !store.managedBusy })
            #expect(store.actionError == nil)
            let updated = try await observer.call(Methods.configGet).config
            #expect(updated["nodes"]?.arrayValue?.contains { $0["name"]?.stringValue == "Updated" } == true)
            try evidence("updated managed status", store.managed)

            store.requestTakeover()
            try #require(await until { store.takeoverRequest != nil })
            store.confirmTakeover()
            try #require(await until(.seconds(12)) { !store.managedBusy })
            #expect(store.actionError == nil)
            #expect(!store.isManaged)
            let local = try await observer.call(Methods.configGet).file.config
            #expect(local["managed"] == nil)
            // Its nodes keep coming from the address.
            #expect(local["subscriptions"]?.arrayValue?.contains { $0["url"]?.stringValue == address("profile.yaml") } == true)
            let taken = try await observer.call(Methods.configGet).config
            #expect(taken["rules"]?.arrayValue?.isEmpty == false)
        }
    }

    @Test func editsAConfigurationNotInUse() async throws {
        try await withKernel { store, observer, _ in
            let text = """
                // for travelling
                {
                  "rules": [{"name": "fixture", "port": 17880, "to": "direct"}],
                  "final": "direct"
                }
                """
            _ = try await observer.call(Methods.profileCreate, NewProfile(config: text, name: "出差"))
            let window = WindowModel(store: store)
            window.attach()
            defer { window.detach() }
            let before = try await observer.call(Methods.configGet)
            let held = try HeldConnection(proxy: 17890, target: "127.0.0.1:17880")
            let flows = try await observer.call(Methods.flowsList, FlowPage()).flows.map(\.id)
            try #require(!flows.isEmpty)

            window.openConfigTarget(.rules(.rules), of: "出差")
            let rules = try #require(window.rules)
            try #require(await until(.seconds(8)) { rules.list.count == 1 })
            rules.beginEdit(0)
            rules.editing?.draft.action = .reject
            try #require(await until(.seconds(8)) { rules.accepted || rules.previewError != nil })
            #expect(rules.previewError == nil)
            rules.commit()
            try #require(await until(.seconds(8)) { rules.editing == nil && !rules.committing }, Comment(rawValue: rules.commitError ?? "still saving"))
            #expect(rules.list.first?.rule["action"]?.stringValue == "reject")
            let written = try await ProfileConnection(observer, name: "出差").call(Methods.configGet).file
            print("written file:\n\(written.text ?? "")")
            #expect(written.text?.contains("// for travelling") == true && written.config["rules"]?.arrayValue?.first?["action"]?.stringValue == "reject")

            // The one in use goes on as it was, with the connection it had.
            let after = try await observer.call(Methods.configGet)
            #expect(after.generation == before.generation && after.file.text == before.file.text && after.file.path == before.file.path)
            #expect(try await observer.call(Methods.flowsList, FlowPage()).flows.map(\.id) == flows)
            #expect(try held.get("/profile.yaml").contains("200 OK"))
            #expect(try await diagnose("127.0.0.1:17880", store).result?.probe.result?.tcpConnected == true)

            window.useOther()
            try #require(await until(.seconds(8)) { window.other == nil && !window.switching })
            #expect(window.page == .rules && window.rules?.store.runs == true)
            let rejected = try await diagnose("127.0.0.1:17880", store)
            #expect(rejected.result?.route.result?.ruleName == "fixture" && rejected.result?.route.failure?.code == .routeRuleRejected)
        }
    }

    @Test func editsASubscriptionNotInUse() async throws {
        try await withKernel { store, observer, fixtures in
            let created = try await observer.call(Methods.profileCreate, NewProfile(name: "机场", url: address("profile.yaml")))
            let name = created.name
            let window = WindowModel(store: store)
            window.attach()
            defer { window.detach() }
            window.page = .config
            let config = try #require(window.config)
            try #require(await until(.seconds(8)) { config.generation != nil })
            let before = try await observer.call(Methods.configGet)
            config.view(name)
            try #require(await until(.seconds(8)) { config.other?.managed?.format == .clash }, Comment(rawValue: config.actionError ?? "no provider"))
            let other = try #require(config.other)
            try evidence("provider of one not in use", other.managed)
            #expect(Profile.names(other.configuration ?? .null).contains("Relay"))

            let profile = fixtures.appending(path: "http/profile.yaml")
            try String(contentsOf: profile, encoding: .utf8).replacingOccurrences(of: "Relay", with: "Updated")
                .write(to: profile, atomically: true, encoding: .utf8)
            other.updateManaged()
            try #require(await until(.seconds(12)) { !other.managedBusy })
            #expect(other.actionError == nil && Profile.names(other.configuration ?? .null).contains("Updated"))

            window.openConfigTarget(.members(.all), of: name)
            let nodes = try #require(window.nodes)
            try #require(await until(.seconds(8)) { nodes.effective != .null })
            #expect(nodes.store.members("Proxy") == ["Updated"])
            window.openConfigTarget(.rules(.rules), of: name)
            let rules = try #require(window.rules)
            try #require(await until(.seconds(8)) { !rules.list.isEmpty && rules.store.isManaged })
            rules.beginEdit(0)
            rules.editing?.draft.action = .reject
            try #require(await until(.seconds(8)) { rules.accepted || rules.previewError != nil })
            #expect(rules.previewError == nil)
            rules.commit()
            try #require(await until(.seconds(8)) { rules.store.takeoverRequest != nil })
            rules.store.confirmTakeover()
            try #require(await until(.seconds(12)) { rules.editing == nil && !rules.store.isManaged }, Comment(rawValue: rules.commitError ?? "still saving"))
            let file = try await ProfileConnection(observer, name: name).call(Methods.configGet).file.config
            #expect(file["managed"] == nil && file["rules"]?.arrayValue?.first?["action"]?.stringValue == "reject")
            let after = try await observer.call(Methods.configGet)
            #expect(after.generation == before.generation && after.file.text == before.file.text)
        }
    }

    /// Somebody's first change to what a provider sends is a rule to one of its nodes, which the
    /// kernel knows by name only until the configuration is the user's own.
    @Test func pointsARuleAtANodeOfASubscription() async throws {
        try await withKernel { store, observer, _ in
            let window = WindowModel(store: store)
            window.attach()
            defer { window.detach() }
            @MainActor func point(_ rules: RulesModel, _ name: String, _ from: String) async throws {
                let store = rules.store
                try #require(await until(.seconds(8)) { store.isManaged && rules.list.count == 1 })
                rules.beginEdit(0)
                #expect(rules.outbounds.contains("Relay"))
                rules.editing?.draft.outbound = "Relay"
                try #require(await until(.seconds(8)) { rules.accepted || rules.previewError != nil })
                #expect(rules.previewError == nil)
                rules.commit()
                try #require(await until(.seconds(8)) { store.takeoverRequest != nil })
                #expect(store.takeoverRequest?.consequence == TextTable.text(.message, "customize_nodes_update"))
                store.confirmTakeover()
                try #require(await until(.seconds(12)) { rules.editing == nil && !store.isManaged }, Comment(rawValue: rules.commitError ?? "still open"))
                let file = try await ProfileConnection(observer, name: name).call(Methods.configGet).file
                print("a rule to a node of \(name):\n\(file.text ?? "")")
                #expect(file.config["managed"] == nil && file.config["rules"]?.arrayValue?.count == 1)
                #expect(file.config["subscriptions"]?.arrayValue?.contains { $0["url"]?.stringValue == from } == true)
                let to = try #require(rules.list.first?.rule["to"]?.stringValue)
                #expect(store.members(to).map { NodeName.short($0, source: store.subscriptionOwner[$0] ?? "") } == ["Relay"])
            }
            // The same address again would only update the first one.
            let spare = address("profile.yaml?spare"), own = address("profile.yaml")
            _ = try await observer.call(Methods.profileCreate, NewProfile(name: "备用", url: spare))
            window.openConfigTarget(.rules(.rules), of: "备用")
            try await point(try #require(window.rules), "备用", spare)
            _ = try await observer.call(Methods.profileCreate, NewProfile(name: "机场", select: true, url: own))
            window.page = .rules
            try await point(try #require(window.rules), "机场", own)
        }
    }

    @Test func addsANodeToASubscription() async throws {
        try await withKernel { store, observer, _ in
            _ = try await observer.call(Methods.profileCreate, NewProfile(name: "机场", select: true, url: address("profile.yaml")))
            try #require(await until(.seconds(8)) { store.isManaged && store.members("Proxy") == ["Relay"] })
            let model = ImportModel(store: store)
            model.input = "socks5://127.0.0.1:17995#Mine"
            model.previewInput()
            try #require(await until(.seconds(8)) { model.preview != nil || model.error != nil }, Comment(rawValue: "no preview"))
            guard case .nodes? = model.preview else {
                Issue.record("not nodes: \(model.error ?? "a configuration")")
                return
            }
            try #require(await until(.seconds(8)) { !model.busy })
            model.group = "Proxy"
            model.apply()
            try #require(await until(.seconds(8)) { store.takeoverRequest != nil }, Comment(rawValue: model.error ?? "not asked"))
            #expect(!model.done)
            store.confirmTakeover()
            try #require(await until(.seconds(12)) { model.done }, Comment(rawValue: model.error ?? "still open"))
            let file = try await observer.call(Methods.configGet).file
            print("a node of one's own:\n\(file.text ?? "")")
            #expect(file.config["managed"] == nil && Profile.names(file.config).contains("Mine") && Profile.final(file.config) == "Proxy")
            // The provider's rule is still there, behind the one for private addresses.
            #expect(Profile.rules(file.config).compactMap(Profile.name) == [ImportPlan.privateRule] && Profile.rules(file.config).count == 2)
            #expect(await until(.seconds(4)) { Set(store.members("Proxy").map { NodeName.short($0, source: store.subscriptionOwner[$0] ?? "") }) == ["Relay", "Mine"] })
        }
    }

    /// Somebody's first change to what a provider sends is to one of its groups.
    @Test func changesAGroupOfASubscription() async throws {
        try await withKernel { store, observer, fixtures in
            func provider(_ nodes: [String]) throws {
                let proxies = nodes.enumerated().map { "  - {name: \($1), type: http, server: 127.0.0.1, port: \(17990 + $0)}" }
                let text = (["proxies:"] + proxies + [
                    "proxy-groups:",
                    "  - {name: Proxy, type: select, proxies: [Auto, JP, HK, US, DIRECT]}",
                    "  - {name: Auto, type: url-test, url: \"http://127.0.0.1:17880/\", proxies: [\(nodes.joined(separator: ", "))]}",
                    "rules:", "  - MATCH,Proxy", "",
                ]).joined(separator: "\n")
                try text.write(to: fixtures.appending(path: "http/groups.yaml"), atomically: true, encoding: .utf8)
            }
            @MainActor func edit(_ nodes: NodesModel, _ body: (inout GroupRevision) throws -> Void) async throws {
                nodes.selection = "Proxy"
                let edit = try #require(nodes.editing)
                var draft = GroupRevision(edit)
                try body(&draft)
                #expect(await nodes.prepareEditorSave(draft.updating(edit)), Comment(rawValue: nodes.planError ?? "no plan"))
                nodes.commit(.write, returnToGroup: true)
            }
            try provider(["HK", "JP", "US"])
            _ = try await observer.call(Methods.profileCreate, NewProfile(name: "机场", select: true, url: address("groups.yaml")))
            let names = try await observer.call(Methods.profileList).filter { $0.current }.map(\.name)
            #expect(names == ["机场"])
            let window = WindowModel(store: store)
            window.attach()
            defer { window.detach() }
            window.page = .nodes
            let nodes = try #require(window.nodes)
            try #require(await until(.seconds(8)) { store.isManaged && nodes.groupTags.contains("Proxy") })

            try await edit(nodes) { draft in
                #expect(draft.rows.map(\.member) == ["Auto", "JP", "HK", "US", "direct"])
                draft.move(.member("US"), to: 0)
            }
            try #require(await until(.seconds(8)) { store.takeoverRequest != nil })
            #expect(store.takeoverRequest?.consequence == TextTable.text(.message, "customize_nodes_update"))
            store.confirmTakeover()
            try #require(await until(.seconds(12)) { nodes.editing == nil && !store.isManaged }, Comment(rawValue: nodes.commitError ?? store.actionError ?? "still open"))
            var text = try await configText(observer)
            print("after the first change:\n\(text)")
            #expect(text.split(separator: "\n").allSatisfy { $0.count < 120 } && !text.contains(": []"))

            // The group is there to be edited again, its subscription where its nodes were.
            try await edit(nodes) { draft in
                #expect(draft.members == ["Auto", "direct"] && draft.sources.map(\.name) == ["127.0.0.1", "127.0.0.1", "127.0.0.1"])
                let taken = draft.included(in: store)
                #expect(draft.rows.map { $0.member ?? taken[$0.source!.id]!.joined(separator: ",") } == ["US", "Auto", "JP", "HK", "direct"])
                draft.move(.member("direct"), to: 0)
                try draft.setNodes(["JP"], of: "127.0.0.1", selected: false) { source in
                    ["HK", "JP", "US"]
                }
            }
            try #require(await until(.seconds(8)) { nodes.editing == nil }, Comment(rawValue: nodes.commitError ?? "still open"))
            #expect(store.members("Proxy") == ["direct", "US", "Auto", "HK"])
            text = try await configText(observer)
            print("after the second change:\n\(text)")

            // The network becoming known reads the groups again as well: nothing else is to do it here.
            try #require(await until(.seconds(12)) { store.info?.network != nil })
            // Its nodes keep coming. The file server tells versions apart by the second.
            try await Task.sleep(for: .seconds(1.1))
            try provider(["HK", "JP", "US", "SG"])
            #expect(!store.members("Auto").contains("SG"))
            nodes.updateSource("127.0.0.1")
            try #require(await until(.seconds(8)) { nodes.updating.isEmpty })
            #expect(store.actionError == nil)
            // In its groups and in the list at once, with nothing opened again.
            try #require(await until(.seconds(1)) { store.members("Auto").contains("SG") })
            #expect(store.members("127.0.0.1").contains("SG") && nodes.source(of: "SG") == "127.0.0.1")
            #expect(store.members("Proxy") == ["direct", "US", "Auto", "HK"])
        }
    }

    @Test func showsManagedFirstFetchPending() async throws {
        try await withKernel { store, observer, fixtures in
            try #require(await until(.seconds(8)) { store.managed?.pending != nil })
            let pending = try #require(store.managed?.pending)
            try evidence("first fetch pending", pending)
            #expect(pending.code == .managedPending)
            #expect(pending.reasonText == "等待首次下载")
            print("pending reason text: \(pending.reasonText)")
            let rejected = try await diagnose("127.0.0.1:17880", store)
            #expect(rejected.result?.probe.result?.tcpConnected != true)

            try FileManager.default.copyItem(at: fixtures.appending(path: "http/profile.yaml"), to: fixtures.appending(path: "http/pending.yaml"))
            store.updateManaged()
            try #require(await until(.seconds(12)) { !store.managedBusy && store.managed?.pending == nil && store.managed?.format == .clash })
            try evidence("first fetch recovered", try await observer.call(Methods.managedStatus))
        }
    }

    /// Both ways to send something elsewhere for a while: from its connection and from the rules.
    @Test func sendsAConnectionElsewhereForAWhile() async throws {
        try await withKernel { store, observer, _ in
            let open = Process()
            open.executableURL = URL(fileURLWithPath: "/usr/bin/curl")
            open.arguments = ["-s", "-p", "-x", "http://127.0.0.1:17890", "--noproxy", "", "--max-time", "20", "telnet://127.0.0.1:17880"]
            open.standardInput = Pipe()
            open.standardOutput = FileHandle.nullDevice
            try open.run()
            defer { open.terminate() }
            let window = WindowModel(store: store)
            window.attach()
            defer { window.detach() }
            // Instead of the window's own, which shows it as a notice.
            var said: [(String, UInt64?)] = []
            store.onChanged = { said.append(($0, $1)) }
            window.page = .connections
            let flows = try #require(window.connections)
            try #require(await until(.seconds(10)) { flows.rows.contains { $0.targetAddress != nil } })
            let row = try #require(flows.rows.first { $0.targetAddress != nil })
            flows.beginReroute(row, to: "offline-node")
            let draft = try #require(flows.reroute, Comment(rawValue: store.actionError ?? ""))
            flows.commitReroute(draft)
            try #require(await until(.seconds(5)) { !said.isEmpty || store.actionError != nil }, Comment(rawValue: store.actionError ?? ""))
            #expect(said.first?.0 == "127.0.0.1 改走 offline-node，1 小时后换回")

            window.page = .rules
            let rules = try #require(window.rules)
            try #require(await until(.seconds(5)) { rules.temporaryCount == 1 })
            rules.search = "www.example.com:443"
            try #require(await until(.seconds(5)) { rules.explanation != nil })
            rules.beginDestination()
            rules.editing?.draft.outbound = "offline-node"
            try #require(await until(.seconds(5)) { rules.accepted || rules.previewError != nil })
            #expect(rules.previewError == nil)
            rules.commit()
            try #require(await until(.seconds(5)) { rules.editing == nil && rules.temporaryCount == 2 }, Comment(rawValue: rules.commitError ?? ""))
            #expect(try await observer.call(Methods.overlayList).count == 2)
            for _ in 0..<2 {
                let before = rules.temporaryCount
                rules.revoke(try #require(rules.list.first { $0.overlay != nil }))
                try #require(await until(.seconds(5)) { rules.temporaryCount == before - 1 })
            }
            #expect(try await observer.call(Methods.overlayList).isEmpty)
        }
    }

    /// Run both kinds of destination through the actual proxy. Preview also includes closed
    /// connections, so compare distinct destinations and check which rule caught them.
    @Test func previewsMixedDestinations() async throws {
        try await withKernel { store, observer, _ in
            let domain = "app-diagnose.test", ip = "127.0.0.1"
            // Open the IP first, before DNS can associate the same loopback address with the name.
            let numeric = try HeldConnection(proxy: 17890, target: "\(ip):17880")
            let named = try HeldConnection(proxy: 17890, target: "\(domain):17880")
            defer { withExtendedLifetime((named, numeric)) {} }

            func check(_ patch: String, _ hosts: [String], target: PlanTarget = .overlay, source: SourceLocation = #_sourceLocation) async throws {
                let result = try await observer.call(Methods.routePreview, PlanRequest(variant: .patch(patch), target: target))
                let changed = result.changed.filter { $0.after.outbound == "offline-node" && $0.after.rule != nil }
                #expect(Set(changed.map(\.destination)) == Set(hosts.map { "\($0):17880" }), sourceLocation: source)
            }

            let rules = RulesModel(store: store)
            defer { rules.detach() }
            await rules.loadConfig()
            rules.add(at: 0)
            rules.type("\(domain)，\(ip)")
            rules.editing?.draft.outbound = "offline-node"
            let edit = try #require(rules.editing)
            let change = try #require(rules.change(edit))
            let write = try #require(change.write)
            try await check(RuleChange.json(write), [domain, ip], target: .write)
            try await check(RuleChange.json(change.overlay), [domain, ip])

            // Site detail may carry a whole list. Home only offers a registrable domain.
            let site = Reroute.Site(SiteKey(key: domain), domains: [domain, ip])
            try await check(Reroute.patch(host: domain, scope: .registrable, outbound: "offline-node", rules: [],
                                          position: .before(0), site: site), [domain, ip])
            try await check(Reroute.patch(host: domain, registrable: domain, scope: .registrable, outbound: "offline-node",
                                          rules: [], position: .before(0)), [domain])

            // Connection detail and a lookup each send exactly the destination shown.
            for host in [domain, ip] {
                try await check(Reroute.patch(host: host, outbound: "offline-node", rules: [], position: .before(0)), [host])
                let lookup = RulesModel(store: store)
                defer { lookup.detach() }
                await lookup.loadConfig()
                lookup.search = host
                try #require(await until(.seconds(4)) { lookup.explanation != nil })
                lookup.addDestination()
                lookup.editing?.draft.outbound = "offline-node"
                let query = try #require(lookup.editing)
                let reroute = try #require(lookup.change(query))
                try await check(RuleChange.json(reroute.overlay), [host])
            }
        }
    }

    @Test func firstRuleEditCanBeUndone() async throws {
        try await freshRules("首次编辑") { rules in
            rules.setEnabled(rules.list[0], false, told: true)
        } check: { view in
            #expect(view.config["rules"]?.arrayValue?.first?["disabled"] == .bool(true))
        }
    }

    @Test func firstRuleStaysUnderHeading() async throws {
        try await freshRules("同一片", swap: true) { rules in
            rules.move(from: 1, to: .init(at: 0, under: false))
        } check: { view in
            #expect(view.ruleBlocks?.first?.above == "Advertising")
            #expect(view.config["rules"]?.arrayValue?.first?["name"] == .string("统计"))
        }
        try await freshRules("另一片") { rules in
            rules.move(from: 0, to: .init(at: 1, under: false))
        } check: { view in
            #expect(view.ruleBlocks?.last?.first == 1 && view.ruleBlocks?.last?.above == "Office")
            #expect(view.config["rules"]?.arrayValue?[1]["name"] == .string("ads"))
        }
        try await freshRules("新规则") { rules in
            rules.add(at: 2)
            rules.type("new.test")
            rules.editing?.draft.outbound = "direct"
            rules.save(.init(.write))
        } check: { view in
            #expect(view.ruleBlocks?.last?.first == 2 && view.ruleBlocks?.last?.above == "Office")
            #expect(view.config["rules"]?.arrayValue?[2]["domain_suffix"] == .array([.string("new.test")]))
        }
    }

    private func freshRules(_ name: String, swap: Bool = false, edit: (RulesModel) -> Void, check: (ConfigView) -> Void) async throws {
        try await withKernel { store, observer, _ in
            let text = """
                {
                  "rules": [
                    // Advertising
                    {"name":"ads","domain":["ads.test"],"to":"direct"},  // 单条
                    {"name":"统计","domain":["stats.test"],"to":"direct"},
                    // Office
                    {"name":"work","domain":["work.test"],"to":"direct"}
                  ],
                  "final":"direct"
                }

                """
            _ = try await observer.call(Methods.profileCreate, NewProfile(config: text, name: name))
            let profile = ProfileConnection(observer, name: name)
            let window = WindowModel(store: store)
            window.attach()
            defer { window.detach() }
            window.openConfigTarget(.rules(.rules), of: name)
            let rules = try #require(window.rules)
            try #require(await until(.seconds(5)) { rules.list.count == 3 && rules.generation == 0 })
            let before = try await profile.call(Methods.configGet)
            let file = URL(fileURLWithPath: try #require(before.file.path))
            let original = try Data(contentsOf: file)
            edit(rules)
            try #require(await until(.seconds(5)) { rules.generation != 0 && rules.still && !rules.saving })
            check(try await profile.call(Methods.configGet))
            if swap {
                var lines = String(decoding: original, as: UTF8.self).components(separatedBy: "\n")
                lines.swapAt(3, 4)
                #expect(try Data(contentsOf: file) == Data(lines.joined(separator: "\n").utf8))
            }
            try #require(await until { window.said.word?.undoable == true })
            window.said.takeBack()
            try #require(await until(.seconds(5)) { window.said.word?.text == "已撤销" })
            #expect(try Data(contentsOf: file) == original)
        }
    }

    private func withKernel(_ body: (KernelStore, RPCConnection, URL) async throws -> Void) async throws {
        let socket = try #require(e2eSocket)
        let fixturePath = try #require(fixturePath)
        let store = KernelStore(connection: RPCConnection(transport: UnixSocketTransport(path: socket)))
        let observer = RPCConnection(transport: UnixSocketTransport(path: socket))
        store.start()
        await observer.start()
        do {
            try #require(await until(.seconds(10)) { store.status.isOpen && store.info != nil && !store.catalog.isEmpty })
            try await body(store, observer, URL(fileURLWithPath: fixturePath, isDirectory: true))
        } catch {
            await observer.stop()
            await store.connection.stop()
            throw error
        }
        await observer.stop()
        await store.connection.stop()
    }

    /// Turns one switch and checks that the other stayed as it was.
    private func switchCapture(
        systemProxy: Bool? = nil, tun: Bool? = nil, _ store: KernelStore, _ observer: RPCConnection
    ) async throws -> CaptureStatus {
        let before = try await observer.call(Methods.captureGet).desired
        if let systemProxy { store.setSystemProxy(systemProxy) }
        if let tun { store.setTun(tun) }
        try #require(await until(.seconds(12)) { !store.captureBusy })
        #expect(store.actionError == nil)
        let status = try await observer.call(Methods.captureGet)
        try evidence("capture system proxy \(String(describing: systemProxy)), TUN \(String(describing: tun))", status)
        let want = (systemProxy ?? before.systemProxy, tun ?? before.tun)
        #expect((status.desired.systemProxy, status.desired.tun) == want)
        #expect(status.actual == CaptureActual(systemProxy: want.0, tun: want.1))
        #expect(store.capture?.desired == status.desired && store.captureLook?.matches == true)
        return status
    }

    private func diagnose(_ target: String, _ store: KernelStore) async throws -> DiagnoseModel {
        let model = DiagnoseModel(store: store)
        model.target = target
        model.run()
        try #require(await until(.seconds(12)) { !model.running })
        let result = try #require(model.result, Comment(rawValue: model.error ?? "no diagnosis"))
        try evidence("diagnose \(target)", result)
        for row in model.rows {
            print("diagnose app \(row.step.rawValue): \(row.value), \(row.details.map(\.value))")
        }
        return model
    }

    private func address(_ file: String) -> String { "http://127.0.0.1:17880/\(file)" }

    private func preview(_ file: String, _ store: KernelStore) async throws -> ImportModel {
        let model = ImportModel(store: store)
        model.input = address(file)
        model.previewInput()
        try #require(await until(.seconds(12)) { !model.busy })
        try #require(model.preview != nil, Comment(rawValue: model.error ?? "no import preview"))
        return model
    }

    private func apply(_ model: ImportModel) async throws {
        model.apply()
        try #require(await until(.seconds(12)) { !model.busy })
        try #require(model.done, Comment(rawValue: model.error ?? "import did not finish"))
    }

    private func configText(_ observer: RPCConnection) async throws -> String {
        let view = try await observer.call(Methods.configGet)
        let path = try #require(view.file.path)
        return try String(contentsOfFile: path, encoding: .utf8)
    }

    private func evidence(_ label: String, _ value: some Encodable) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        print("\(label): \(String(decoding: try encoder.encode(value), as: UTF8.self))")
    }
}

/// A tunnel through the kernel's HTTP proxy that stays open between two questions.
private final class HeldConnection {
    private let fd: Int32

    init(proxy: UInt16, target: String) throws {
        fd = socket(AF_INET, SOCK_STREAM, 0)
        var wait = timeval(tv_sec: 5, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &wait, socklen_t(MemoryLayout<timeval>.size))
        var address = sockaddr_in()
        address.sin_family = sa_family_t(AF_INET)
        address.sin_port = proxy.bigEndian
        address.sin_addr.s_addr = inet_addr("127.0.0.1")
        let connected = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) }
        }
        try #require(connected == 0)
        let answer = try ask("CONNECT \(target) HTTP/1.1\r\nHost: \(target)\r\n\r\n")
        try #require(answer.contains(" 200 "), Comment(rawValue: answer))
    }

    deinit { close(fd) }

    func get(_ path: String) throws -> String { try ask("GET \(path) HTTP/1.0\r\n\r\n") }

    private func ask(_ text: String) throws -> String {
        try #require(text.withCString { write(fd, $0, strlen($0)) } == text.utf8.count)
        var buffer = [UInt8](repeating: 0, count: 4096)
        let n = read(fd, &buffer, buffer.count)
        try #require(n > 0)
        return String(decoding: buffer[..<n], as: UTF8.self)
    }
}
