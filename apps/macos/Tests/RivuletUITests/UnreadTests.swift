import AppKit
import RivuletControl
import SwiftUI
import Testing

@testable import RivuletKit
@testable import RivuletUI

/// Until a page's data is read it does not say that there is none: it shows nothing of it, or
/// that it is being read.
@MainActor
@Suite(.serialized) struct UnreadTests {
    /// Opens a page of a kernel that has not answered yet, or that answered only for the app's state.
    @Test(arguments: [Page.overview, .nodes, .rules, .insight, .config, .logs, .tailscale, .wireguard, .settings], [false, true])
    func nothingIsSaidToBeNone(page: Page, known: Bool) async throws {
        _ = NSApplication.shared
        NSApp.perform(NSSelectorFromString("accessibilitySetValue:forAttribute:"), with: true as NSNumber, with: "AXEnhancedUserInterface")
        let defaults = try #require(UserDefaults(suiteName: "rivulet-unread-tests"))
        let kernel = SampleKernel()
        if !known { kernel.answersAfter = .seconds(30) }
        let store = KernelStore(connection: kernel), model = WindowModel(store: store)
        let window = MainWindowView.makeWindow(model: model, settings: AppSettings(defaults: defaults))
        window.setContentSize(NSSize(width: 1300, height: 800))
        window.setFrameOrigin(NSPoint(x: -9000, y: -9000))
        store.start()
        model.attach()
        defer { model.detach(); window.close() }
        if known {
            try #require(await until { store.isRead && model.lastChange != nil })
            kernel.answersAfter = .seconds(30)
        }
        let parts: [String?] = page == .insight ? ["links", "discoveries"] : page == .rules ? RulesModel.Tab.allCases.map(\.rawValue) : [nil]
        for part in parts {
            if page == .insight, let mode = part.flatMap(InsightMode.init(rawValue:)) { model.insightMode = mode }
            model.page = page
            if let tab = part.flatMap(RulesModel.Tab.init(rawValue:)) { model.rules?.tab = tab }
            let root = try #require(window.contentView?.superview)
            var said: [String] = []
            for _ in 0..<6 {
                root.layoutSubtreeIfNeeded()
                said += ClickableTests.texts(in: root)
                try await Task.sleep(for: .milliseconds(60))
            }
            let none = Set(said.filter { $0.contains("没有") || $0.contains("暂无") || $0.contains(/(^|\s)0(\s|$)/) })
            #expect(none.isEmpty, "\(page) \(part ?? "") \(known): \(none.sorted())")
        }
    }
    /// Come back to, the rules are there as they were read last, while they are read anew.
    @Test func theRulesAreThereOnTheWayBack() async throws {
        let kernel = SampleKernel()
        kernel.showRules(.notes)
        let store = KernelStore(connection: kernel), model = WindowModel(store: store)
        store.start()
        model.attach()
        defer { model.detach() }
        model.page = .rules
        try #require(await until { model.rules?.loaded == true && model.rules?.setsLoaded == true && model.rules?.hits != nil })
        let count = try #require(model.rules?.list.count)
        model.rules?.open(3)
        model.rules?.search = "ads"
        model.page = .nodes
        kernel.answersAfter = .seconds(30)
        model.page = .rules
        let rules = try #require(model.rules)
        #expect(rules.loaded && rules.setsLoaded && rules.list.count == count && rules.hits != nil && !rules.ruleSets.isEmpty)
        // Nothing was changed: the details do not come back, and all the rules show.
        #expect(rules.editing == nil && rules.selection.isEmpty && rules.visible.count == count)

        // Read anew, it is what the kernel says now.
        kernel.answersAfter = .zero
        kernel.showRules(.notes, count: 40)
        model.page = .nodes
        model.page = .rules
        #expect(await until { model.rules?.list.count ?? 0 >= 40 })
    }
}
