import AppKit
import RivuletControl
import SwiftUI
import Testing

@testable import RivuletKit
@testable import RivuletUI

/// Putting another configuration to use, from its page.
@MainActor
@Suite(.serialized) struct UseTests {
    @Test func nothingBesideTheButtonMoves() async throws {
        _ = NSApplication.shared
        NSApp.perform(NSSelectorFromString("accessibilitySetValue:forAttribute:"), with: true as NSNumber, with: "AXEnhancedUserInterface")
        let kernel = SampleKernel()
        kernel.showProfiles()
        let store = KernelStore(connection: kernel), config = ConfigModel(store: store)
        store.start()
        try #require(await until { store.status.isOpen })
        await config.load()
        config.view("测试")
        try #require(await until { config.viewing == "测试" && config.requested == nil })
        // Keep the page at a fixed width. The split view can still be settling on its sidebar width.
        let window = NSWindow(contentRect: NSRect(x: -9000, y: -9000, width: 785, height: 760), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let root = NSHostingView(rootView: ConfigPage(model: config, beginImport: {}))
        window.contentView = root
        window.orderFront(nil)
        defer { config.detach(); window.close() }
        /// The controls over the page, by their names; the button's own changes, and so does the row's of the configuration.
        func places() -> [String: NSRect] {
            root.layoutSubtreeIfNeeded()
            let over = ClickableTests.frames(in: root).filter { $0.frame.minY > window.frame.maxY - 185 }
            return Dictionary(over.map { ($0.name, $0.frame) }, uniquingKeysWith: { first, _ in first })
        }
        let words = ["使用这份配置", "正在切换", "使用中", "测试"]
        var before: [String: NSRect] = [:]
        try #require(await until {
            before = places()
            return before.count > 3 && before.keys.contains { $0.contains(words[0]) }
        })
        // Hold each phase while the window lays out. The button itself stops accepting clicks.
        let steps = AsyncStream<Void>.makeStream()
        defer { steps.continuation.finish() }
        var waiting = 0
        config.use.waitUntil = { _ in
            waiting += 1
            for await _ in steps.stream { break }
        }
        func check(until ready: () -> Bool) async throws {
            try #require(await until {
                let now = places()
                for (name, frame) in before where !words.contains(where: name.contains) {
                    #expect(now[name] == frame, "\(name) went from \(frame) to \(String(describing: now[name]))")
                }
                return ready() && !now.keys.contains { $0.contains(words[0]) }
            })
        }
        config.switchProfile("测试")
        try await check { waiting == 1 && config.switching == "测试" }
        steps.continuation.yield()
        try await check { waiting == 2 && config.switched == "测试" }
        steps.continuation.yield()
        try await check { config.switched == nil }
        #expect(config.currentProfile == "测试")
    }

    /// What is done at once does not dim the buttons for a frame; what takes a while does.
    @Test func onlyWorkThatTakesAWhileDimsTheButtons() async throws {
        let kernel = SampleKernel()
        kernel.showProfiles()
        let store = KernelStore(connection: kernel), model = WindowModel(store: store)
        store.start()
        model.attach()
        defer { model.detach() }
        model.page = .config
        try #require(await until { model.config?.profiles.count ?? 0 > 1 && model.config?.generation != nil })
        let config = try #require(model.config)
        config.renameProfile("测试", to: "测试 2")
        #expect(config.busy && !config.works)
        #expect(await until { !config.busy })
        #expect(!config.works)

        kernel.answersAfter = .milliseconds(500)
        config.renameProfile("测试 2", to: "测试")
        #expect(!config.works)
        #expect(await until { config.works })
        kernel.answersAfter = .zero
        #expect(await until { !config.busy })
        #expect(!config.works)
    }
}
