import AppKit
import RivuletControl
import SwiftUI
import Testing

@testable import RivuletKit
@testable import RivuletUI
@testable import RivuletViews

/// Every control of every page is where a click on it arrives: no view lies over it. A view
/// that covers a page and takes its clicks looks right in every screenshot.
@MainActor
@Suite(.serialized) struct ClickableTests {
    @Test(arguments: [Page.overview, .nodes, .rules, .config, .logs, .tailscale, .wireguard, .settings], [900.0, 1500])
    func everyControlTakesItsClick(page: Page, width: Double) async throws {
        // SwiftUI describes its views only once something asks for accessibility.
        _ = NSApplication.shared
        NSApp.perform(NSSelectorFromString("accessibilitySetValue:forAttribute:"), with: true as NSNumber, with: "AXEnhancedUserInterface")
        let defaults = try #require(UserDefaults(suiteName: "rivulet-clickable-tests"))
        let store = KernelStore(connection: SampleKernel())
        let model = WindowModel(store: store)
        let window = MainWindowView.makeWindow(model: model, settings: AppSettings(defaults: defaults))
        window.setContentSize(NSSize(width: width, height: width * 0.6))
        window.setFrameOrigin(NSPoint(x: -9000, y: -9000))
        store.start()
        model.attach()
        defer { model.detach(); window.close() }
        model.page = page
        let root = try #require(window.contentView?.superview)

        var controls: [Control] = []
        #expect(await until {
            root.layoutSubtreeIfNeeded()
            controls = Self.controls(in: root)
            return store.status.isOpen && controls.count > 12
        })
        for control in controls {
            let point = window.convertPoint(fromScreen: NSPoint(x: control.frame.midX, y: control.frame.midY))
            let hit = root.hitTest(root.superview?.convert(point, from: nil) ?? point)
            let arrives = hit.map { $0.isDescendant(of: control.owner) || control.owner.isDescendant(of: $0) } ?? false
            #expect(arrives, "\(control.name) at \(point) is under \(hit.map { String(describing: type(of: $0)) } ?? "nothing")")
        }
    }

    @Test func deletionWaitsForTheRecentSites() async throws {
        NSApplication.shared.perform(NSSelectorFromString("accessibilitySetValue:forAttribute:"), with: true as NSNumber, with: "AXEnhancedUserInterface")
        let kernel = SampleKernel()
        kernel.showRules(.usual)
        let store = KernelStore(connection: kernel)
        store.start()
        let rules = RulesModel(store: store)
        try #require(await until { store.status.isOpen && store.runtime != nil })
        await rules.load()
        let index = try #require(rules.list.firstIndex { $0.name == "公司网站" })
        rules.open(index)
        rules.recentTask?.cancel()
        let edit = try #require(rules.editing)
        let window = NSWindow(contentRect: NSRect(x: -9000, y: -9000, width: 480, height: 1600), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let root = NSHostingView(rootView: RulePanel(model: rules, edit: edit, delete: { _ in }))
        window.contentView = root
        window.orderFront(nil)
        defer { window.close(); rules.detach() }
        func labels() -> [String] {
            root.layoutSubtreeIfNeeded()
            return Self.controls(in: root).map(\.name)
        }
        try #require(await until { !labels().isEmpty })
        #expect(!labels().contains { $0.contains("删除这条规则") })
        rules.loadRecent()
        try #require(await until { labels().contains { $0.contains("删除这条规则") } })
        #expect(labels().contains { $0.contains("cdn.example.org") })
    }

    private struct Control {
        var name: String
        /// What of it shows, on the screen.
        var frame: NSRect
        /// The view that draws it.
        var owner: NSView
    }

    /// The words shown under `root`, in its order.
    static func texts(in root: NSView) -> [String] {
        guard let window = root.window else { return [] }
        var found: [String] = [], seen = Set<ObjectIdentifier>()
        func walk(_ element: NSObject) {
            guard seen.insert(ObjectIdentifier(element)).inserted else { return }
            found += ["AXValue", "AXDescription", "AXTitle"].compactMap { read(element, $0) as? String }.filter { !$0.isEmpty }
            for child in read(element, "AXChildren") as? [NSObject] ?? [] where !(child is NSWindow) { walk(child) }
        }
        walk(window)
        return found
    }

    /// The controls under `root` by their names, each where it shows on the screen.
    static func frames(in root: NSView) -> [(name: String, frame: NSRect)] { controls(in: root).map { ($0.name, $0.frame) } }

    private static let roles: Set<String> = [
        "AXButton", "AXCheckBox", "AXRadioButton", "AXPopUpButton", "AXMenuButton", "AXTextField", "AXLink", "AXSlider",
    ]

    private static func controls(in root: NSView) -> [Control] {
        guard let window = root.window else { return [] }
        var found: [Control] = [], seen = Set<ObjectIdentifier>()
        func walk(_ element: NSObject, owner: NSView, clip: NSRect) {
            guard seen.insert(ObjectIdentifier(element)).inserted else { return }
            let owner = element as? NSView ?? owner
            let role = read(element, "AXRole") as? String ?? ""
            let frame = (read(element, "AXFrame") as? NSValue)?.rectValue ?? .zero
            let clip = role == "AXScrollArea" ? clip.intersection(frame) : clip
            let shown = frame.intersection(clip)
            let name = ["AXDescription", "AXTitle"].compactMap { read(element, $0) as? String }.first { !$0.isEmpty }
            // The buttons behind ⌘1–⌘9 have no name and are not there to be clicked.
            if roles.contains(role), role != "AXButton" || name != nil, shown.width > 4, shown.height > 4 {
                found.append(Control(name: "\(role) \(name ?? "")", frame: shown, owner: owner))
            }
            for child in read(element, "AXChildren") as? [NSObject] ?? [] where !(child is NSWindow) { walk(child, owner: owner, clip: clip) }
        }
        walk(window, owner: root, clip: window.frame)
        return found
    }

    /// The way another process's request comes in: SwiftUI's nodes answer nothing else in full.
    private typealias Entry = @convention(c) (AnyObject, NSString) -> Unmanaged<AnyObject>?
    private static let entry = unsafeBitCast(
        dlsym(dlopen(nil, RTLD_NOW), "NSAccessibilityEntryPointValueForAttribute"), to: Entry.self)
    static func read(_ element: NSObject, _ attribute: String) -> AnyObject? {
        entry(element, attribute as NSString)?.takeUnretainedValue()
    }

    private typealias Action = @convention(c) (AnyObject, NSString) -> Void
    private static let action = unsafeBitCast(
        dlsym(dlopen(nil, RTLD_NOW), "NSAccessibilityEntryPointPerformAction"), to: Action.self)
    static func perform(_ name: String, on element: NSObject) { action(element, name as NSString) }
}
