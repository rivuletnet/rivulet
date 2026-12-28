import AppKit
import RivuletControl
import RivuletKit
import RivuletUI
import RivuletViews
import SwiftUI

/// The insight window over the made-up day (`ReportScenario`): both pages, everything one can
/// choose on their left, and the sizes and names that crowd them. `only` keeps the shots whose
/// name contains it.
@MainActor
func insightShots(sample: SampleKernel, store: KernelStore, appearances: [(String, NSAppearance.Name)], out: URL, only: String?) throws {
    GlassStandIns.renderingOffscreen = true
    let common = NSSize(width: 1000, height: 680), small = NSSize(width: 730, height: 488), large = NSSize(width: 1680, height: 1010)

    struct Shot {
        let name: String
        var scenario = ReportScenario.slow
        let size: NSSize
        let choose: @MainActor (WindowModel) async -> Void
    }
    func problem(_ kind: InsightProblemKind, _ model: WindowModel, running: Bool? = nil) -> InsightProblem? {
        model.discovery.problems.first { $0.kind == kind && (running == nil || ($0.endedMs == nil) == running) }
    }
    @MainActor @Sendable func settle(_ model: WindowModel) async { await model.discovery.refresh(showing: model.insightMode == .discoveries) }
    let safari = LinkPoint(.source("app", "com.apple.Safari"), "Safari")
    func site(_ model: WindowModel, _ condition: InsightCondition) -> LinkPoint? {
        model.discovery.conditions.first { $0.key.axis == .site && $0.value == condition }.flatMap { key, _ in
            if case .site(let name) = key { LinkPoint(.site(name), name) } else { nil }
        }
    }
    func node(_ model: WindowModel) -> LinkPoint? { problem(.slow, model, running: true)?.point }
    let shots: [Shot] = [
        Shot(name: "links", size: common) { _ in },
        Shot(name: "links-rate", size: common) { $0.links.sort = .downRate },
        Shot(name: "links-small", size: small) { _ in },
        Shot(name: "links-large", size: large) { _ in },
        Shot(name: "links-app", size: common) { $0.choose([safari]) },
        Shot(name: "links-app-small", size: small) { $0.choose([safari]) },
        Shot(name: "links-app-large", size: large) { $0.choose([safari]) },
        Shot(name: "links-site", size: common) { m in site(m, .slow).map { m.choose([$0]) } },
        Shot(name: "links-site-failing", size: common) { m in m.choose([LinkPoint(.site("github.com"), "github.com")]) },
        Shot(name: "links-site-part", size: common) { m in m.links.axis = .site; m.choose([LinkPoint(.site("bilibili.com"), "bilibili.com")]) },
        Shot(name: "links-site-small", size: small) { m in m.choose([LinkPoint(.site("github.com"), "github.com")]) },
        Shot(name: "links-node", size: common) { m in node(m).map { m.choose([$0]) } },
        Shot(name: "links-node-small", size: small) { m in node(m).map { m.choose([$0]) } },
        Shot(name: "links-node-large", size: large) { m in node(m).map { m.choose([$0]) } },
        Shot(name: "links-long", scenario: .many, size: large) { $0.links.axis = .site; $0.links.sort = .downRate },
        Shot(name: "links-record", size: common) { m in
            m.choose([safari])
            if let g = m.flowGroups, let row = g.rows.first(where: { $0.kind == .active && $0.app == "com.apple.Safari" }) {
                m.links.inspect(g.trace(row), at: InsightInterval.ms(Date()))
            }
        },
        Shot(name: "links-record-slow", size: common) { m in
            if let g = m.flowGroups, let row = g.rows.first(where: { $0.timing?.slowIn != nil }) {
                m.links.inspect(g.trace(row), at: InsightInterval.ms(Date()))
            }
        },
        Shot(name: "site-test", size: common) { m in m.examine("www.example.com:443") },
        Shot(name: "links-failed", size: common) { $0.links.status = .failed; $0.links.axis = .site },
        Shot(name: "links-failed-calm", scenario: .calm, size: common) { $0.links.status = .failed; $0.links.axis = .site },
        Shot(name: "links-none", size: common) { $0.links.search = "nothing.example" },
        Shot(name: "links-empty", scenario: .empty, size: common) { _ in },
        Shot(name: "links-many", scenario: .many, size: common) { $0.links.axis = .exit },
        Shot(name: "links-many-node", scenario: .many, size: small) { m in
            m.links.axis = .exit
            if let row = m.flowGroups?.rows.first(where: { $0.kind == .active }) { m.choose([LinkPoint(.exit(row.outbound), row.outbound)]) }
        },
        Shot(name: "discoveries", size: common) { $0.insightMode = .discoveries },
        Shot(name: "discoveries-days", size: common) { $0.insightMode = .discoveries; $0.discovery.choose(.days) },
        Shot(name: "discoveries-small", size: small) { $0.insightMode = .discoveries },
        Shot(name: "discoveries-large", size: large) { $0.insightMode = .discoveries },
        Shot(name: "discoveries-calm", scenario: .calm, size: common) { $0.insightMode = .discoveries },
        Shot(name: "discoveries-empty", scenario: .empty, size: common) { $0.insightMode = .discoveries },
        Shot(name: "discoveries-many", scenario: .many, size: common) { $0.insightMode = .discoveries },
        Shot(name: "problem-slow", size: common) { m in m.insightMode = .discoveries; problem(.slow, m, running: true).map { m.show($0) } },
        Shot(name: "problem-slow-small", size: small) { m in m.insightMode = .discoveries; problem(.slow, m, running: true).map { m.show($0) } },
        Shot(name: "problem-failing", size: common) { m in m.insightMode = .discoveries; problem(.failing, m).map { m.show($0) } },
        Shot(name: "problem-switched", size: common) { m in m.insightMode = .discoveries; problem(.switched, m).map { m.show($0) } },
        Shot(name: "problem-network", size: common) { m in m.insightMode = .discoveries; problem(.slow, m, running: false).map { m.show($0) } },
        Shot(name: "problem-old", size: common) { m in m.insightMode = .discoveries; m.discovery.problems.last.map { m.show($0) } },
        Shot(name: "problem-connections", size: common) { m in
            m.insightMode = .discoveries
            guard let slow = problem(.slow, m, running: true) else { return }
            m.show(slow)
            await m.showConnections(of: slow)
        },
    ]
    for shot in shots where only.map({ shot.name.contains($0) }) ?? true {
        sample.showReport(shot.scenario)
        try wait { await store.reloadSample() }
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            let previous = model.insightMode
            model.links = LinkInvestigation()
            model.insightMode = .links
            model.attach()
            model.insightDetached = true
            StandIn.model = model
            defer { StandIn.model = nil }
            let window = InsightWorkspace.makeWindow(model)
            window.setContentSize(shot.size)
            show(window, appearance: appearance)
            try wait { await model.loadInsight(); await settle(model) }
            while !model.discovery.loaded { spin(0.05) }
            // Two seconds give the rates and their totals.
            for second in 1...2 { sample.moveReport(UInt64(second)); spin(0.25) }
            try wait { await shot.choose(model); await settle(model) }
            spin(0.9)
            try capture(window.attachedSheet ?? window, to: out.appending(path: "\(shot.name)-\(name).png"))
            if let sheet = window.attachedSheet { window.endSheet(sheet) }
            window.orderOut(nil)
            model.insightMode = previous
            model.detach()
            window.close()
        }
    }
}
