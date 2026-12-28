import AppKit
import RivuletControl
import RivuletKit
import RivuletUI

/// The pictures of the READMEs and the manual (`docs/public/shots`): the app's own windows as the
/// window server draws them, with their real glass and shadow. Needs the screen-recording permission,
/// and shows the windows behind every other one for a moment. `icons` holds the sites' own icons, a
/// file for each named after its domain; they are not kept in the repository.
@MainActor
func showcase(sample: SampleKernel, store: KernelStore, appearances: [(String, NSAppearance.Name)], icons: URL?, out: URL) throws {
    guard CGPreflightScreenCaptureAccess() else { throw CocoaError(.executableNotLoadable) }
    GlassStandIns.renderingOffscreen = false
    lookActive()
    if let icons {
        let domains = try FileManager.default.contentsOfDirectory(atPath: icons.path).filter { !$0.hasPrefix(".") }
        // Those that a page shows are read.
        for domain in domains { _ = SiteIcons.shared.icon(for: domain) }
        try wait {
            await SiteIcons.shared.offer(domains.map { InsightSite(hosts: [], iconDomain: $0, kind: .domain, name: $0) }) { domain in
                InsightIcon(domain: domain, image: try Data(contentsOf: icons.appending(path: domain)).base64EncodedString(), service: domain)
            }
        }
        if let missing = domains.first(where: { SiteIcons.shared.icon(for: $0) == nil }) { print("no icon in \(missing)") }
    }
    /// The sidebar's glass takes its colors from the application's appearance.
    func inEach(_ make: (WindowModel) -> NSWindow, _ page: String, _ prepare: (WindowModel) throws -> Void) throws {
        for (name, appearance) in appearances {
            NSApp.appearance = NSAppearance(named: appearance)
            let model = WindowModel(store: store)
            model.range = .minute
            model.attach()
            let window = make(model)
            show(window, appearance: appearance)
            try prepare(model)
            spin(2)
            if page == "home" { try wait { await store.alignSampleSeconds() } }
            try photograph(window, to: out.appending(path: "mac-\(page)-\(name).png"))
            window.orderOut(nil)
            model.detach()
            window.close()
        }
    }
    sample.showHome(.rule)
    sample.showWireGuardWorking()
    try wait { await store.reloadSample() }
    try inEach({ MainWindowView.makeWindow(model: $0) }, "home") { model in
        model.page = .overview
        try wait { await model.loadInsight() }
    }
    sample.showRules(.usual, count: nil)
    try wait { await store.reloadSample() }
    try inEach({ MainWindowView.makeWindow(model: $0) }, "rules") { $0.page = .rules }
    sample.showReport(.slow)
    try wait { await store.reloadSample() }
    try inEach({ model in
        model.insightMode = .discoveries
        model.insightDetached = true
        let window = InsightWorkspace.makeWindow(model)
        window.setContentSize(NSSize(width: 1000, height: 680))
        return window
    }, "insight") { model in
        try wait { await model.loadInsight(); await model.discovery.refresh(showing: true) }
        while !model.discovery.loaded { spin(0.05) }
    }
}

/// The window server's picture of one window, shadow included.
@MainActor
private func photograph(_ window: NSWindow, to url: URL) throws {
    let shot = Process()
    shot.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    shot.arguments = ["-x", "-l\(window.windowNumber)", url.path]
    try shot.run()
    shot.waitUntilExit()
    print(url.path)
}

/// Windows draw as the one in use, without taking the keyboard from the application that is, and
/// do not notice the pointer that happens to be over them.
@MainActor
private func lookActive() {
    let yes: @convention(block) (NSWindow) -> Bool = { _ in true }
    for name in ["hasKeyAppearance", "hasMainAppearance", "_hasActiveAppearance", "_hasKeyAppearance", "isKeyWindow", "isMainWindow"] {
        guard let method = class_getInstanceMethod(NSWindow.self, NSSelectorFromString(name)) else { continue }
        method_setImplementation(method, imp_implementationWithBlock(yes))
    }
    let nothing: @convention(block) (NSView, NSTrackingArea) -> Void = { _, _ in }
    if let method = class_getInstanceMethod(NSView.self, #selector(NSView.addTrackingArea(_:))) {
        method_setImplementation(method, imp_implementationWithBlock(nothing))
    }
}
