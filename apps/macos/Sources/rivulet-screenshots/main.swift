// Renders the popover and the main window's pages into PNG files, in light and dark.
//
// Only this tool's own windows are rendered, offscreen. Glass is represented
// with an opaque backing. No other application or screen contents are captured.
//
//   swift run rivulet-screenshots                     sample data (the mockup's)
//   swift run rivulet-screenshots --socket <path>     a running kernel
//   swift run rivulet-screenshots --out <dir>         default: ../../target/agent/app
//   swift run rivulet-screenshots --popover           menu bar popover: running, interrupted capture and standby
//   swift run rivulet-screenshots --menubar           only the menu bar item and its menu
//   swift run rivulet-screenshots --icons             what stands for each thing, in each place
//   swift run rivulet-screenshots --settings          only the settings page
//   swift run rivulet-screenshots --devices           paired devices in the settings, the pairing card, who follows a configuration
//   swift run rivulet-screenshots --share             giving a configuration, being offered one, a passphrase
//   swift run rivulet-screenshots --attention         the activity panel and notification switches
//   swift run rivulet-screenshots --home              the home page at several sizes or on --sample <dir>
//   swift run rivulet-screenshots --levels            shared conclusions: home, activity, network and node details, 最近
//   swift run rivulet-screenshots --first-run         first profile, network choice and application check
//   swift run rivulet-screenshots --insight           only the insight page, in each sample case
//   swift run rivulet-screenshots --insight-activity  domain activity, search and failed dial
//   swift run rivulet-screenshots --network           only a network's name: its menu, renaming, the Wi-Fi name
//   swift run rivulet-screenshots --rolling           only the rolling digits, frame by frame
//   swift run rivulet-screenshots --endpoints         only the endpoints: sidebar, +, WireGuard, forms, paths
//   swift run rivulet-screenshots --connections       only the connections page, in each sample case
//   swift run rivulet-screenshots --incidents <file>  statistics with an insight.incidents result over the sample
//   swift run rivulet-screenshots --rules             rules, a query, editing and rule sets
//   swift run rivulet-screenshots --statistics [--focus]  statistics on real samples, or just targets at two sizes
//   swift run rivulet-screenshots --tracks [--sample <dir>] [--narrow]  activity, selection, comparison, records
//   swift run rivulet-screenshots --insight-review --review-file <json>  the detached window on an insight.review reply
//   swift run rivulet-screenshots --discoveries [--narrow]  the independent window with current and recovered findings
//   swift run rivulet-screenshots --links            inspect connections in the independent Mac window
//   swift run rivulet-screenshots --insight-scenes [--sample <dir>]  the review's scenes on a real data sample
//   swift run rivulet-screenshots --logs              only the logs page
//   swift run rivulet-screenshots --nodes-config      only the nodes page's automatic groups and the configuration history
//   swift run rivulet-screenshots --profile-use       a configuration not in use, while it is put to use
//   swift run rivulet-screenshots --profiles          configuration history and previewing another file without switching
//   swift run rivulet-screenshots --traffic           only the traffic chart: the card in each range, the home page, the popover
//   swift run rivulet-screenshots --standby           only running, standby and updating states
//   swift run rivulet-screenshots --walk <dir>        works the app with real clicks and keys (Walk.swift)
//   swift run rivulet-screenshots --showcase [--site-icons <dir>]  the pictures of the READMEs and the manual, with real glass
//   swift run rivulet-screenshots --light | --dark    one appearance only
import AppKit
import RivuletControl
import RivuletUI
import SwiftUI

@MainActor
func spin(_ seconds: Double) {
    RunLoop.main.run(until: Date().addingTimeInterval(seconds))
}

final class Box<T>: @unchecked Sendable {
    var value: Result<T, any Error>?
}

/// Waits for an async result while the main run loop keeps drawing.
@MainActor
func wait<T: Sendable>(_ body: @escaping @Sendable () async throws -> T) throws -> T {
    let box = Box<T>()
    Task.detached {
        do { box.value = .success(try await body()) } catch { box.value = .failure(error) }
    }
    while box.value == nil { spin(0.02) }
    return try box.value!.get()
}

/// The views below `root` that pass `test`, without what is inside them.
@MainActor
func descendants(of root: NSView, _ test: (NSView) -> Bool) -> [NSView] {
    root.subviews.flatMap { test($0) ? [$0] : descendants(of: $0, test) }
}

/// Draws one of this process's windows, title bar and toolbar included, into a PNG.
/// Glass (the sidebar, the inspector, the toolbar's controls) does not draw this way; it
/// is painted back from stand-ins (`paintGlass`, `paintToolbar`). ScreenCaptureKit, which
/// would show it, refuses even this process's own windows without the screen-recording
/// permission.
///
/// The tool runs from the top level, outside any run loop pass, so what AppKit autoreleases
/// here (the window's bitmap, tens of MB at 2x, and the PNG) would sit in the outermost
/// pool until exit; each capture drains its own.
@MainActor
func capture(_ window: NSWindow, to url: URL) throws {
    if let model = StandIn.model, !model.insightDetached, model.page == .overview, model.range == .minute,
        model.store.connection is SampleKernel, !model.store.seconds.isEmpty
    {
        try wait { await model.store.alignSampleSeconds() }
    }
    try autoreleasepool {
        guard let frame = window.contentView?.superview else { throw CocoaError(.fileWriteUnknown) }
        frame.layoutSubtreeIfNeeded()
        guard let rep = frame.bitmapImageRepForCachingDisplay(in: frame.bounds) else { throw CocoaError(.fileWriteUnknown) }
        // What blurs a list's edge under the title bar composites in the window server; here it
        // would only cut the sidebar's top out of the picture.
        let edges = descendants(of: frame) { NSStringFromClass(type(of: $0)) == "NSScrollPocket" && !$0.isHidden }
        edges.forEach { $0.isHidden = true }
        defer { edges.forEach { $0.isHidden = false } }
        frame.cacheDisplay(in: frame.bounds, to: rep)
        paintGlass(in: frame, rep: rep)
        paintToolbar(in: frame, rep: rep)
        guard let png = rep.representation(using: .png, properties: [:]) else { throw CocoaError(.fileWriteUnknown) }
        try png.write(to: url)
    }
    print(url.path)
}

/// Keeps the top `points` of a 2x PNG: the title bar and the toolbar.
func cropTop(_ url: URL, points: CGFloat) throws {
    guard let rep = NSBitmapImageRep(data: try Data(contentsOf: url)), let image = rep.cgImage else { return }
    let scale = CGFloat(rep.pixelsWide) / rep.size.width
    guard let top = image.cropping(to: CGRect(x: 0, y: 0, width: CGFloat(image.width), height: points * scale)),
        let png = NSBitmapImageRep(cgImage: top).representation(using: .png, properties: [:])
    else { return }
    try png.write(to: url)
}

/// Glass (the sidebar, the inspector) composites in the window server and comes out blank
/// from `cacheDisplay`, contents and all. In its place the app's stand-ins
/// (`GlassStandIns`) are drawn on their own, over a plain fill, at the same place.
/// The window model behind the main window being captured, for the glass stand-ins.
@MainActor enum StandIn {
    static var model: WindowModel?
}

/// Draws a SwiftUI view at `size` into a bitmap, in its own offscreen window.
@MainActor
func bitmap(_ view: AnyView, size: CGSize, appearance: NSAppearance) -> NSBitmapImageRep? {
    let host = NSHostingView(rootView: view.frame(width: size.width, height: size.height))
    host.frame = NSRect(origin: .zero, size: size)
    let w = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
    w.isReleasedWhenClosed = false
    w.appearance = appearance
    w.contentView = host
    w.orderBack(nil)
    spin(0.5)
    host.layoutSubtreeIfNeeded()
    // Closed, not only ordered out: AppKit keeps an open window, and its backing store, to the end.
    defer { w.close() }
    guard let rep = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { return nil }
    host.cacheDisplay(in: host.bounds, to: rep)
    w.contentView = nil
    return rep
}

@MainActor
func paintGlass(in root: NSView, rep: NSBitmapImageRep) {
    // The sidebar's and the inspector's panels; the window's own material and the
    // toolbar's draw well enough already.
    let glass = descendants(of: root) {
        NSStringFromClass(type(of: $0)) == "NSGlassEffectView" && $0.bounds.width > 40 && $0.bounds.height > 40
    }
    if ProcessInfo.processInfo.environment["GLASS_DEBUG"] != nil {
        for g in glass {
            print("glass", NSStringFromClass(type(of: g)), g.convert(g.bounds, to: root), g.subviews.map { NSStringFromClass(type(of: $0)) })
        }
    }
    let appearance = root.window?.effectiveAppearance ?? NSAppearance.currentDrawing()
    for g in glass {
        let rect = g.convert(g.bounds, to: root)
        // The left panel is the sidebar, the right one the inspector.
        let view: AnyView? = StandIn.model.flatMap { rect.minX < 1 ? GlassStandIns.sidebar($0) : GlassStandIns.inspector($0) }
        guard let view, let part = bitmap(view, size: rect.size, appearance: appearance) else { continue }
        let r = root.isFlipped ? NSRect(x: rect.minX, y: root.bounds.height - rect.maxY, width: rect.width, height: rect.height) : rect
        let restore = rect.minX < 1 ? titleBarControls(in: r, root: root, rep: rep) : nil
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        appearance.performAsCurrentDrawingAppearance {
            (rect.minX < 1 ? NSColor.underPageBackgroundColor : NSColor.windowBackgroundColor).setFill()
            r.fill()
            part.draw(in: r, from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
        }
        NSGraphicsContext.restoreGraphicsState()
        restore?()
    }
}

/// Puts back what the title bar draws above the sidebar, its buttons, once the sidebar is painted:
/// each pixel that is not the bar's own ground.
@MainActor
func titleBarControls(in sidebar: NSRect, root: NSView, rep: NSBitmapImageRep) -> (() -> Void)? {
    guard let content = root.window?.contentLayoutRect else { return nil }
    let scale = CGFloat(rep.pixelsWide) / root.bounds.width
    func pixel(_ x: Int, _ y: Int) -> [Int] {
        var p = [Int](repeating: 0, count: rep.samplesPerPixel)
        rep.getPixel(&p, atX: x, y: y)
        return p
    }
    let ground = pixel(Int(sidebar.midX * scale), Int(4 * scale))
    var kept: [(Int, Int, [Int])] = []
    for y in 0..<Int((root.bounds.height - content.maxY) * scale) {
        for x in Int(sidebar.minX * scale)..<Int(sidebar.maxX * scale) {
            let p = pixel(x, y)
            if zip(p, ground).contains(where: { abs($0 - $1) > 8 }) { kept.append((x, y, p)) }
        }
    }
    return { for (x, y, var p) in kept { rep.setPixel(&p, atX: x, y: y) } }
}

/// The toolbar's glass controls draw wrong offscreen: a selected segment comes out as a
/// blank plate, and a glass button's symbol and title take colours that do not follow the
/// appearance (a white symbol in light, a black title in dark). Both are painted back
/// over the platter's own fill: the selected segment as a plate with its label, the
/// kernel button as its symbol and title.
@MainActor
func paintToolbar(in root: NSView, rep: NSBitmapImageRep) {
    let appearance = root.window?.effectiveAppearance ?? NSAppearance.currentDrawing()
    let scale = CGFloat(rep.pixelsWide) / root.bounds.width
    // The bitmap's context runs from the bottom left, in points.
    func flip(_ r: NSRect) -> NSRect {
        root.isFlipped ? NSRect(x: r.minX, y: root.bounds.height - r.maxY, width: r.width, height: r.height) : r
    }
    // Covers `r` (in the bitmap's context) with the capture's pixel at `p`, the platter's
    // fill there: copied as it is, since a colour read back and drawn shifts.
    // Only inside the capsule `r` rounds to, so an end segment keeps the platter's edge.
    func cover(_ r: NSRect, from p: NSPoint) {
        func pixel(_ x: CGFloat, _ y: CGFloat) -> (Int, Int) { (Int(x * scale), Int((root.bounds.height - y) * scale)) }
        var sample = [Int](repeating: 0, count: rep.samplesPerPixel)
        let (sx, sy) = pixel(p.x, p.y)
        rep.getPixel(&sample, atX: sx, y: sy)
        let (x0, y1) = pixel(r.minX, r.minY)
        let (x1, y0) = pixel(r.maxX, r.maxY)
        let capsule = NSBezierPath(roundedRect: r, xRadius: r.height / 2, yRadius: r.height / 2)
        for y in y0..<y1 {
            for x in x0..<x1 {
                let point = NSPoint(x: (CGFloat(x) + 0.5) / scale, y: root.bounds.height - (CGFloat(y) + 0.5) / scale)
                if capsule.contains(point) { rep.setPixel(&sample, atX: x, y: y) }
            }
        }
    }
    func draw(_ body: () -> Void) {
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        appearance.performAsCurrentDrawingAppearance(body)
        NSGraphicsContext.restoreGraphicsState()
    }
    if appearance.bestMatch(from: [.aqua, .darkAqua]) == .aqua,
        let toggle = root.window?.toolbar?.visibleItems?.first(where: {
            $0.itemIdentifier == .toggleSidebar || $0.itemIdentifier.rawValue.hasSuffix(".toggleSidebar")
        })?.view {
        let box = flip(toggle.convert(toggle.bounds, to: root))
        draw {
            let style = NSImage.SymbolConfiguration(pointSize: 15, weight: .regular)
                .applying(.init(hierarchicalColor: .labelColor))
            guard let glyph = NSImage(systemSymbolName: "sidebar.left", accessibilityDescription: nil)?
                .withSymbolConfiguration(style) else { return }
            glyph.draw(at: NSPoint(x: box.midX - glyph.size.width / 2, y: box.midY - glyph.size.height / 2),
                       from: .zero, operation: .sourceOver, fraction: 1)
        }
    }
    let platters = descendants(of: root) { NSStringFromClass(type(of: $0)) == "NSToolbarPlatterView" }
    func segmented(_ v: NSView) -> NSSegmentedControl? {
        (v as? NSSegmentedControl) ?? v.subviews.lazy.compactMap(segmented).first
    }
    let plate = NSColor(Theme.toolbarSelection)
    for p in platters {
        guard let c = segmented(p), c.selectedSegment >= 0 else { continue }
        let insight = c.segmentCount == 3 && c.label(forSegment: 1) == "排查"
        let frame = c.convert(c.bounds, to: root)
        let widths = (0..<c.segmentCount).map { c.width(forSegment: $0) }
        let even = frame.width / CGFloat(c.segmentCount)
        func rect(_ i: Int) -> NSRect {
            let x = frame.minX + (0..<i).reduce(0) { $0 + (widths[$1] > 0 ? widths[$1] : even) }
            return flip(NSRect(x: x, y: frame.minY, width: widths[i] > 0 ? widths[i] : even, height: frame.height))
        }
        // The other segments' labels lose their vibrancy after the first capture and come
        // out black; drawn again in the secondary colour.
        for i in 0..<c.segmentCount where !insight && i != c.selectedSegment {
            let r = rect(i)
            let text = NSAttributedString(
                string: c.label(forSegment: i) ?? "",
                attributes: [.font: c.font ?? .systemFont(ofSize: 13), .foregroundColor: NSColor.secondaryLabelColor])
            let size = text.size()
            let spot = NSRect(x: r.midX - size.width / 2 - 2, y: r.midY - size.height / 2, width: size.width + 4, height: size.height)
            cover(spot.insetBy(dx: 0, dy: -spot.height / 2).intersection(r.insetBy(dx: 0, dy: 6)), from: NSPoint(x: spot.minX - 3, y: r.midY + 7))
            draw { text.draw(at: NSPoint(x: r.midX - size.width / 2, y: r.midY - size.height / 2)) }
        }
        let segment = rect(c.selectedSegment)
        let label = c.label(forSegment: c.selectedSegment) ?? ""
        // The blank plate sits a few points inside the segment; its edge shows the fill.
        let sampleX = insight ? rect(1).minX + 1 : segment.minX + 1
        cover(segment.insetBy(dx: 1.5, dy: 3), from: NSPoint(x: sampleX, y: segment.midY))
        draw {
            plate.setFill()
            let r = segment.insetBy(dx: 4, dy: 5)
            NSBezierPath(roundedRect: r, xRadius: r.height / 2, yRadius: r.height / 2).fill()
            let text = NSAttributedString(
                string: label,
                attributes: [.font: c.font ?? .systemFont(ofSize: 13), .foregroundColor: NSColor.labelColor])
            let size = text.size()
            text.draw(at: NSPoint(x: segment.midX - size.width / 2, y: segment.midY - size.height / 2))
        }
    }
    // The kernel button: the rightmost platter.
    guard let model = StandIn.model, !model.insightDetached, !model.editingInPlace,
        let face = model.toolbarControl.face,
        let button = platters.max(by: { $0.convert($0.bounds, to: root).minX < $1.convert($1.bounds, to: root).minX }),
        segmented(button) == nil
    else { return }
    let platter = button.convert(button.bounds, to: root)
    guard platter.midX > root.bounds.midX, platter.width > platter.height else { return }
    let view = AnyView(
        Label(face.title, systemImage: face.symbol).labelStyle(.titleAndIcon)
            .font(.system(size: 13, weight: .medium)).foregroundStyle(.primary)
            .frame(maxWidth: .infinity, maxHeight: .infinity))
    guard let part = bitmap(view, size: platter.size, appearance: appearance) else { return }
    let r = flip(platter)
    cover(r.insetBy(dx: 7, dy: 6), from: NSPoint(x: r.minX + 6, y: r.midY))
    draw {
        part.draw(in: r, from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
    }
}

/// Lets windows keep the frame they are given, even taller than the screen, which a
/// titled window is otherwise held to.
func unclampWindows() {
    let block: @convention(block) (NSWindow, NSRect, NSScreen?) -> NSRect = { _, frame, _ in frame }
    let selector = #selector(NSWindow.constrainFrameRect(_:to:))
    guard let method = class_getInstanceMethod(NSWindow.self, selector) else { return }
    method_setImplementation(method, imp_implementationWithBlock(block))
}

@MainActor
func show(_ window: NSWindow, appearance: NSAppearance.Name) {
    window.appearance = NSAppearance(named: appearance)
    // Inside the main screen so the window server composites it, behind every other window.
    let screen = NSScreen.main?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
    window.setFrameOrigin(NSPoint(x: screen.minX + 20, y: screen.maxY - window.frame.height - 20))
    window.orderBack(nil)
    spin(1.2)
}

@MainActor
func main() throws {
    RivuletLanguage.configure()
    GlassStandIns.renderingOffscreen = true
    let args = CommandLine.arguments
    func value(_ flag: String) -> String? {
        guard let i = args.firstIndex(of: flag), i + 1 < args.count else { return nil }
        return args[i + 1]
    }
    let packageRoot = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent()
    let out = URL(fileURLWithPath: value("--out") ?? packageRoot.appending(path: "../../target/agent/app").standardized.path)
    try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)

    _ = NSApplication.shared
    NSApp.setActivationPolicy(.accessory)
    fixDoubleClickInterval()
    if args.contains("--walk") { isolateWalk() }

    // Rolling digits frame by frame: the number's changes, a column per moment of the roll.
    if args.contains("--rolling") {
        let changes: [(from: String, to: String, rising: Bool)] = [
            ("220", "653", true), ("653", "1.43", true), ("1.43", "9", false), ("99", "100", true), ("12.5", "8.07", false),
        ]
        let moments: [CFTimeInterval] = [0, 0.03, 0.06, 0.09, 0.12, 0.15, 0.18, 0.22]
        for (name, appearance) in [("light", NSAppearance(named: .aqua)!), ("dark", NSAppearance(named: .darkAqua)!)] {
            guard let rep = RollingFrames.strip(changes, at: moments, appearance: appearance),
                let png = rep.representation(using: .png, properties: [:])
            else { continue }
            let url = out.appending(path: "rolling-\(name).png")
            try png.write(to: url)
            print(url.path)
        }
        return
    }

    let connection: any KernelConnection
    let suffix: String
    if let socket = value("--socket") {
        connection = RPCConnection(transport: UnixSocketTransport(path: socket))
        suffix = "-live"
    } else {
        connection = SampleKernel()
        suffix = ""
        // The shared conclusions sample (apps/fixtures/conclusions), moved to now.
        ConclusionSample.current = try ConclusionSample.load(
            folder: ConclusionSample.folder(root: packageRoot.appending(path: "../..").standardized), now: Date())
    }
    let fixture = value("--sample").map { URL(fileURLWithPath: $0) }
    let sceneFolder = fixture ?? packageRoot.appending(path: "../fixtures/insight-vm").standardized
    let recordedHome = (args.contains("--home") || args.contains("--popover")) && fixture != nil
    if recordedHome, let sample = connection as? SampleKernel {
        try sample.useRecordedOverview(from: sceneFolder)
        if args.contains("--popover") {
            // No Tailnet status, device capture or live overlays in the recording.
            sample.respond(Methods.tailscaleStatus.name, with: [TailscaleStatus]())
            sample.respond(Methods.captureGet.name, with: nil)
            if var info = sample.response(Methods.daemonInfo.name, as: DaemonInfo.self) {
                info.overlays = nil
                sample.respond(Methods.daemonInfo.name, with: info)
            }
        }
    } else if !Set(args).isDisjoint(with: ["--levels", "--home", "--showcase"]), let sample = connection as? SampleKernel {
        // These scenarios provide their own conclusions. The generic demo's
        // attention stream describes a different set of nodes and rules.
        sample.respond(Methods.attentionList.name, with: [AttentionItem]())
    }
    let store = KernelStore(connection: connection)
    // A pretend service: registered, carrying the kernel the sample reports.
    store.service = ServiceController(
        registry: PreviewDaemonRegistry(status: .enabled), admin: PreviewAdmin(),
        env: ServiceEnvironment(
            bundledKernel: "/Applications/Rivulet.app/Contents/Helpers/rivulet", bundledBuild: store.kernelBuild,
            cliServiceInstalled: { false }, signingProblem: nil))
    store.start()
    // As the app does while the popover is open.
    store.setDemand("popover", true)
    let deadline = Date().addingTimeInterval(5)
    while store.runtime == nil && Date() < deadline { spin(0.05) }
    if !recordedHome, let sample = connection as? SampleKernel {
        store.addSampleRecent()
        // A rule set that failed to update, as the kernel reports it.
        sample.push(
            .ruleSetFailed(
                RuleSetFailure(
                    category: .connect, code: .downloadConnect, error: "connect: connection refused", fallback: .cached, name: "ads", params: [:])))
        sample.respond(Methods.ruleSetList.name, with: SampleKernel.ruleSets(now: Date(), failing: true))
        // The sample's configuration file, edited outside the app and not applied yet.
        let file = URL(fileURLWithPath: SampleKernel.configPath)
        try? FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? (SampleKernel.configText + "// edited in another editor\n").write(to: file, atomically: true, encoding: .utf8)
    }
    spin(0.5)

    if let page = value("--usage") {
        let size = (value("--size") ?? "1000x680").split(separator: "x").compactMap { Double($0) }
        store.setDemand("popover", false)
        usage(page, store: store, size: NSSize(width: size[0], height: size[1]), seconds: value("--seconds").flatMap(Double.init) ?? 20,
              alone: args.contains("--alone"), hidden: args.contains("--hidden"), scroll: args.contains("--scroll"))
        return
    }
    if let dir = value("--walk") {
        let folder = URL(fileURLWithPath: dir)
        store.service = walkService(
            value("--case") ?? "running", store: store, dir: folder, kernel: value("--kernel"),
            example: packageRoot.appending(path: "../../examples/minimal.jsonc").standardized.path)
        if let sample = connection as? SampleKernel, let scenario = value("--report").flatMap(ReportScenario.init(rawValue:)) {
            sample.showReport(scenario)
            try wait { await store.reloadSample() }
            let start = Date()
            Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { _ in sample.moveReport(UInt64(-start.timeIntervalSinceNow)) }
        }
        if args.contains("--rules"), let sample = connection as? SampleKernel {
            sample.showRules(value("--sample").flatMap(RuleSample.init(rawValue:)) ?? .usual, count: value("--count").flatMap(Int.init))
            if args.contains("--follow") { sample.showComputer() }
            try wait { await store.reloadSample() }
        }
        Walk(dir: folder, store: store).serve()
        return
    }
    if args.contains("--menubar") {
        try menuBar(store: store, out: out)
        return
    }
    let appearances: [(String, NSAppearance.Name)] =
        args.contains("--light")
        ? [("light", .aqua)] : args.contains("--dark") ? [("dark", .darkAqua)] : [("light", .aqua), ("dark", .darkAqua)]

    if args.contains("--icons") {
        for (name, appearance) in appearances {
            let url = out.appending(path: "icons-\(name).png")
            try render(IconTable(), size: CGSize(width: 600, height: 720), appearance: appearance, to: url)
        }
        return
    }

    if args.contains("--showcase"), let sample = connection as? SampleKernel {
        try showcase(sample: sample, store: store, appearances: appearances, icons: value("--site-icons").map { URL(fileURLWithPath: $0) }, out: out)
        return
    }
    if args.contains("--insight"), let sample = connection as? SampleKernel {
        try insightShots(sample: sample, store: store, appearances: appearances, out: out, only: value("--only"))
        return
    }

    if args.contains("--import-only"), let sample = connection as? SampleKernel {
        try importAndManaged(sample: sample, store: store, appearances: appearances, out: out, onlyImport: true)
        return
    }
    if args.contains("--first-run"), let sample = connection as? SampleKernel {
        for (name, appearance) in appearances {
            let fresh = KernelStore(connection: SampleKernel())
            let service = ServiceController(
                registry: PreviewDaemonRegistry(status: .notRegistered), admin: PreviewAdmin(),
                env: ServiceEnvironment(
                    bundledKernel: "/Applications/Rivulet.app/Contents/Helpers/rivulet", bundledBuild: nil,
                    cliServiceInstalled: { false }, signingProblem: nil, systemConfigExists: { false },
                    existingConfig: { NSHomeDirectory() + "/.config/rivulet/config.jsonc" }, example: "minimal.jsonc"))
            fresh.service = service
            let model = WindowModel(store: fresh)
            model.sharing = Sharing(backend: SampleShare(.alone), name: "客厅的 Mac")
            model.sharing.setActive(true)
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model)
            show(window, appearance: appearance)
            try capture(window, to: out.appending(path: "first-run-import-\(name).png"))
            service.firstRun.review(SampleKernel.firstProfile, from: .text("https://example.org/config"))
            show(window, appearance: appearance)
            try capture(window, to: out.appending(path: "first-run-review-\(name).png"))
            service.firstRun.follow(service)
            show(window, appearance: appearance)
            try capture(window, to: out.appending(path: "first-run-follow-\(name).png"))
            window.orderOut(nil)
            window.close()

            var active = ServiceEnvironment(
                bundledKernel: "/Applications/Rivulet.app/Contents/Helpers/rivulet", bundledBuild: store.kernelBuild,
                cliServiceInstalled: { true }, signingProblem: nil)
            active.useSMAppService = false
            let installed = ServiceController(registry: PreviewDaemonRegistry(status: .enabled), admin: PreviewAdmin(), env: active)
            store.service = installed
            installed.firstRun.mode = .tun
            installed.firstRun.leave(.confirm)
            installed.firstRun.apply(store)
            let activeModel = WindowModel(store: store)
            StandIn.model = activeModel
            let connected = MainWindowView.makeWindow(model: activeModel)
            show(connected, appearance: appearance)
            try capture(connected, to: out.appending(path: "first-run-ready-\(name).png"))
            if var flow = sample.response(Methods.flowsList.name, as: FlowList.self)?.flows.first {
                flow.startedMs = UInt64(Date().timeIntervalSince1970 * 1000)
                flow.app = "Safari"
                sample.respond(Methods.flowsList.name, with: FlowList(flows: [flow], total: 1))
            }
            spin(2.2)
            try capture(connected, to: out.appending(path: "first-run-connected-\(name).png"))
            connected.orderOut(nil)
            connected.close()
            StandIn.model = nil
        }
        return
    }

    @MainActor func onPopover(_ view: AnyView, appearance: NSAppearance.Name, to url: URL) throws {
        let effect = NSVisualEffectView()
        effect.material = .popover
        effect.state = .active
        effect.blendingMode = .behindWindow
        effect.wantsLayer = true
        effect.layer?.cornerRadius = 12
        effect.layer?.masksToBounds = true
        let host = NSHostingView(rootView: view)
        host.frame = NSRect(origin: .zero, size: host.fittingSize)
        effect.frame = host.frame
        effect.addSubview(host)
        let pop = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        pop.contentView = effect
        pop.isOpaque = false
        pop.backgroundColor = .clear
        show(pop, appearance: appearance)
        try capture(pop, to: url)
        pop.orderOut(nil)
    }

    if args.contains("--popover"), let sample = connection as? SampleKernel {
        func snapshot(_ state: String) throws {
            spin(0.4)
            for (name, appearance) in appearances {
                try onPopover(AnyView(PopoverView(store: store, actions: .none)), appearance: appearance,
                              to: out.appending(path: "popover-\(state)-\(name).png"))
            }
        }
        if recordedHome {
            try snapshot("archive")
            return
        }
        try snapshot("running")
        // Opened over a browser: its sites, some hosts of one domain among them.
        let lists = [Methods.flowsList.name, "flows.list.closed"].map { ($0, sample.response($0, as: FlowList.self)) }
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        let browsed: [(String, String, UInt64, UInt64)] = [
            ("en.wikipedia.org", "wikipedia.org", 4_200_000, 20_000), ("upload.wikimedia.org", "wikimedia.org", 2_400_000, 25_000),
            ("www.example.com", "example.com", 900_000, 90_000), ("img.example.com", "example.com", 2_100_000, 80_000),
            ("docs.example.org", "example.org", 380_000, 260_000), ("ping.example.net", "example.net", 900, 5_000),
        ]
        let flows = browsed.enumerated().map { i, site in
            var flow = Flow(
                destination: "192.0.2.\(i + 1):443", domain: site.0, generation: 52, id: UInt64(9000 + i), inbound: "mixed-in", network: .tcp,
                route: RouteSummary(outbound: "tokyo-naive", reason: "final"), source: "127.0.0.1:\(52000 + i)")
            flow.registrableDomain = site.1
            flow.app = "com.google.Chrome"
            flow.downloadedBytes = site.2
            flow.startedMs = now - site.3
            return flow
        }
        sample.respond(Methods.flowsList.name, with: FlowList(flows: flows, total: UInt64(flows.count)))
        sample.respond("flows.list.closed", with: FlowList(flows: [], total: 0))
        for (name, appearance) in appearances {
            let recent = RecentSites(app: "com.google.Chrome", store: store)
            try wait { await recent.load() }
            try onPopover(AnyView(PopoverView(store: store, actions: .none, recent: recent)), appearance: appearance,
                          to: out.appending(path: "popover-sites-\(name).png"))
        }
        // Over an app without connections.
        let none = RecentSites(app: "com.example.none", store: store)
        try wait { await none.load() }
        try onPopover(AnyView(PopoverView(store: store, actions: .none, recent: none)), appearance: .aqua,
                      to: out.appending(path: "popover-sites-none-light.png"))
        for (method, list) in lists { if let list { sample.respond(method, with: list) } }
        let desired = CaptureSettings(inbound: "mixed-in", systemProxy: true)
        let changed = SampleKernel.capture(desired: desired, actual: CaptureActual(systemProxy: false, tun: false))
        sample.respond(Methods.captureGet.name, with: changed)
        sample.push(.captureChanged(CaptureChange(external: true, status: changed)))
        try snapshot("mismatch")
        _ = try wait { try await sample.call(Methods.standbySet, Standby(standby: true)) }
        try snapshot("standby")
        return
    }

    // The traffic chart: the card alone in each range, the home page's first screen and
    // the menu bar popover.
    if args.contains("--traffic") {
        for (name, appearance) in appearances {
            if let sample = connection as? SampleKernel,
                let point = sample.response("traffic.history.minute", as: TrafficHistory.self)?.points.last {
                let view = TrafficMinuteView(point: point, connection: sample)
                let minute = NSWindow(contentViewController: NSHostingController(rootView: view))
                minute.styleMask = [.borderless]
                show(minute, appearance: appearance)
                try capture(minute, to: out.appending(path: "traffic-minute-\(name).png"))
                minute.orderOut(nil)
            }
            try onPopover(
                AnyView(PopoverView(store: store, actions: .none)), appearance: appearance,
                to: out.appending(path: "popover\(suffix)-\(name).png"))

            let model = WindowModel(store: store)
            model.attach()
            StandIn.model = model
            let card = NSWindow(contentViewController: NSHostingController(rootView: TrafficCardStandIn(model: model)))
            card.styleMask = [.borderless]
            let window = MainWindowView.makeWindow(model: model)
            model.page = .overview
            for range in TrafficRange.allCases {
                model.range = range
                show(card, appearance: appearance)
                try capture(card, to: out.appending(path: "traffic-card-\(range.rawValue)\(suffix)-\(name).png"))
                show(window, appearance: appearance)
                try capture(window, to: out.appending(path: "overview-\(range.rawValue)\(suffix)-\(name).png"))
            }
            // Today, then away from the home page and back, and in a window opened anew:
            // the range stays.
            model.range = .day
            model.page = .rules
            show(window, appearance: appearance)
            model.page = .overview
            show(window, appearance: appearance)
            try capture(window, to: out.appending(path: "overview-day-back\(suffix)-\(name).png"))
            card.orderOut(nil)
            window.orderOut(nil)
            window.close()
            let again = WindowModel(store: store)
            again.attach()
            StandIn.model = again
            let reopened = MainWindowView.makeWindow(model: again)
            show(reopened, appearance: appearance)
            spin(1.5)
            try capture(reopened, to: out.appending(path: "overview-day-reopened\(suffix)-\(name).png"))
            reopened.orderOut(nil)
            // The tool's own defaults keep the range; leave the first one for the next run.
            again.range = .minute
        }
        return
    }

    // A popover is a separate window. Render the same panel over an opaque backing.
    @MainActor func panel(_ view: some View, _ appearance: NSAppearance.Name, to url: URL) throws {
        let host = NSHostingView(rootView: view.background(.background))
        host.frame = NSRect(origin: .zero, size: host.fittingSize)
        let w = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        w.isReleasedWhenClosed = false
        w.contentView = host
        defer { w.close() }
        show(w, appearance: appearance)
        w.setContentSize(host.fittingSize)
        spin(0.3)
        try capture(w, to: url)
    }

    @MainActor func attentionList() throws {
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            try wait { await model.loadInsight() }
            try panel(DeviceActivityPanel(model: model), appearance, to: out.appending(path: "attention-list\(suffix)-\(name).png"))
            model.detach()
        }
    }
    // The activity panel, the same toolbar on another page, and notification settings.
    if args.contains("--attention") {
        unclampWindows()
        try attentionList()
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model, settings: AppSettings())
            model.page = .rules
            show(window, appearance: appearance)
            spin(0.6)
            try capture(window, to: out.appending(path: "attention-rules\(suffix)-\(name).png"))
            model.page = .settings
            window.setContentSize(NSSize(width: 1040, height: 680))
            show(window, appearance: appearance)
            spin(0.6)
            try capture(window, to: out.appending(path: "attention-settings\(suffix)-\(name).png"))
            window.orderOut(nil)
            window.close()
            model.detach()
        }
        StandIn.model = nil
        return
    }

    if args.contains("--devices"), let sample = connection as? SampleKernel {
        unclampWindows()
        for (name, appearance) in appearances {
            sample.changeLinks { $0 = SampleKernel.links() }
            let model = WindowModel(store: store)
            model.attach()
            model.page = .settings
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model, settings: AppSettings())
            func shoot(_ file: String, width: CGFloat = 1040, height: CGFloat = 800) throws {
                window.setContentSize(NSSize(width: width, height: height))
                show(window, appearance: appearance)
                window.makeFirstResponder(nil)
                spin(0.8)
                try capture(window, to: out.appending(path: "\(file)-\(name).png"))
            }
            try shoot("devices-list")
            try shoot("devices-narrow", width: 900)
            sample.showViewing("id-iPhone")
            sample.changeLink("id-小米手机") { $0.access = LinkAccess() }
            // One that a command let change this Mac too.
            var study = SampleKernel.awayLinks().devices[1]
            study.state = .connected
            study.access = LinkAccess(manage: true)
            sample.changeLinks { $0.devices.append(study) }
            try shoot("devices-viewing", height: 960)
            sample.stopViewing("id-iPhone")
            sample.changeLinks { $0.devices[0].access = nil }
            sample.changeLinks { $0 = SampleKernel.awayLinks() }
            try shoot("devices-away")
            sample.changeLinks { $0 = SampleKernel.links(); $0.listener = SampleKernel.portTaken }
            try shoot("devices-port-taken")
            sample.changeLinks { $0.devices = []; $0.listener = nil }
            try shoot("devices-none")
            sample.changeLinks { $0 = SampleKernel.links() }
            sample.send(.status(.retrying(reason: L("Rivulet 没有运行"))))
            try shoot("devices-disconnected")
            model.page = .config
            try shoot("devices-config-disconnected", height: 640)
            model.page = .settings
            sample.send(.status(.open))
            sample.send(.opened)
            model.page = .config
            try shoot("devices-config", height: 640)
            window.orderOut(nil)
            model.detach()
            window.close()

            // The card on its own, as a sheet does not draw offscreen, from code to device.
            func card(_ file: String, _ change: (PairingModel) -> Void = { _ in }) throws {
                let pairing = PairingModel(store: store)
                spin(0.3)
                change(pairing)
                spin(0.2)
                try panel(PairingSheet(model: pairing), appearance, to: out.appending(path: "devices-\(file)-\(name).png"))
                spin(0.2)
            }
            try card("pair-waiting")
            try card("pair-expired") { sample.endPairing(.expired); spin(0.2); $0.read() }
            try card("pair-locked") { sample.endPairing(.locked); spin(0.2); $0.read() }
            try card("pair-done") { sample.endPairing(.paired, by: SampleKernel.newPhone()); spin(0.2); $0.read() }
            sample.changeLinks { $0 = SampleKernel.links(); $0.listener = SampleKernel.portTaken }
            try card("pair-port-taken")
            sample.respond(Methods.linkPair.name, with: RpcError(code: ErrorCode.unsupported, message: "this kernel cannot pair", reasonCode: .rpcUnsupported))
            try card("pair-failed")
            sample.respond(Methods.linkPair.name, with: nil)
        }
        StandIn.model = nil
        return
    }

    // A configuration for someone else, and one from someone.
    if args.contains("--share") {
        unclampWindows()
        for (name, appearance) in appearances {
            func sharing(_ scenario: SampleShare.Scenario) -> Sharing {
                let sharing = Sharing(backend: SampleShare(scenario), name: "客厅的 Mac")
                sharing.setActive(true)
                return sharing
            }
            for (file, scenario) in [("alone", SampleShare.Scenario.alone), ("waiting", .near), ("denied", .denied)] {
                let nearby = sharing(scenario)
                let page = ShareModel(SampleShare.given, sharing: nearby)
                Task { @MainActor in
                    try? await Task.sleep(for: .seconds(0.7))
                    if file == "waiting", let phone = nearby.devices.first { page.tap(phone) }
                }
                try panel(SharePage(model: page), appearance, to: out.appending(path: "share-\(file)-\(name).png"))
                nearby.setActive(false)
            }
            let importer = ImportModel(store: store, share: SampleShare())
            importer.input = SampleShare.sealed(SampleShare.given)
            importer.previewInput()
            importer.sealed?.passphrase = "k7mp-3xqd"
            importer.previewInput()
            try panel(ImportSheet(model: importer) {}, appearance, to: out.appending(path: "share-passphrase-\(name).png"))
            for (file, scenario) in [("seen", SampleShare.Scenario.alone), ("denied", .denied)] {
                let nearby = sharing(scenario)
                try panel(ImportSheet(model: ImportModel(store: store), sharing: nearby) {}, appearance, to: out.appending(path: "share-import-\(file)-\(name).png"))
                nearby.close()
            }

            let model = WindowModel(store: store)
            model.attach()
            StandIn.model = model
            model.page = .config
            let window = MainWindowView.makeWindow(model: model, settings: AppSettings())
            show(window, appearance: appearance)
            let nearby = sharing(.offers)
            nearby.receive(UUID(), true)
            let question = ShareQuestion(nearby) { window }
            spin(2.5)
            if let sheet = window.attachedSheet { try capture(sheet, to: out.appending(path: "share-offer-\(name).png")) }
            withExtendedLifetime(question) {}
            nearby.close()
            spin(0.5)
            window.orderOut(nil)
            model.detach()
            window.close()
            StandIn.model = nil
        }
        return
    }

    // This Mac follows another: joining it, how the configuration stands, and what stays
    // read-only on the pages of the configuration.
    if args.contains("--follow"), let sample = connection as? SampleKernel {
        unclampWindows()
        for (name, appearance) in appearances {
            // Any change of the configuration reads it again.
            func follow(_ shown: SampleKernel.FollowCase) {
                sample.showComputer(shown)
                sample.send(.opened)
                spin(0.4)
            }
            follow(.current)
            let model = WindowModel(store: store)
            model.attach()
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model, settings: AppSettings())
            func shoot(_ file: String, _ page: Page, width: CGFloat = 1040, height: CGFloat = 720) throws {
                model.page = page
                window.setContentSize(NSSize(width: width, height: height))
                show(window, appearance: appearance)
                window.makeFirstResponder(nil)
                spin(0.8)
                try capture(window, to: out.appending(path: "follow-\(file)-\(name).png"))
            }
            try shoot("devices", .settings, height: 860)
            sample.openToHost()
            try shoot("devices-open", .settings, width: 900, height: 860)
            try shoot("config", .config)
            for shown in [SampleKernel.FollowCase.refused, .unreachable, .waiting] {
                follow(shown)
                try shoot("config-\(shown.rawValue)", .config)
            }
            follow(.current)
            try shoot("rules", .rules)
            model.rules?.tab = .ruleSets
            try shoot("rule-sets", .rules)
            try shoot("nodes", .nodes)
            model.nodes?.initialScope = .source(SampleKernel.addedSource)
            try shoot("nodes-source", .nodes)
            window.orderOut(nil)
            model.detach()
            window.close()

            func card(_ file: String, _ join: JoinModel, _ change: (JoinModel) -> Void = { _ in }) throws {
                spin(0.3)
                change(join)
                spin(0.5)
                try panel(JoinSheet(model: join), appearance, to: out.appending(path: "follow-\(file)-\(name).png"))
            }
            sample.showPhone()
            func join(_ code: String = "") -> JoinModel {
                JoinModel(calls: LinkCalls(computer: store), deviceName: "客厅的 Mac", code: code, follows: true)
            }
            try card("join", join())
            try card("join-code", join(SampleKernel.pairingCode))
            try card("join-not-a-code", join("https://example.com"))
            try card("join-expired", join(SampleKernel.pairingCode + "&expired")) { $0.pair() }
            try card("join-choose", join(SampleKernel.pairingCode)) { $0.pair() }
            // Paired before: why its configurations cannot be had.
            sample.refuseFollowing()
            func paired() throws -> JoinModel { JoinModel(calls: LinkCalls(computer: store), paired: store.links!.devices[0]) }
            try card("choose-refused", paired())
            sample.showPhone(host: .lost)
            spin(0.2)
            try card("choose-lost", paired())
        }
        StandIn.model = nil
        return
    }

    // The settings page at everyday sizes, with and without remote access; with `--wash`, it,
    // the home page, a list and the popover in each choice of the gradient.
    if args.contains("--settings") || args.contains("--wash"), let sample = connection as? SampleKernel {
        unclampWindows()
        var env = ServiceEnvironment(
            bundledKernel: "/Applications/Rivulet.app/Contents/Helpers/rivulet", bundledBuild: store.kernelBuild,
            cliServiceInstalled: { true }, signingProblem: nil)
        env.command = .preview(in: FileManager.default.temporaryDirectory.appending(path: UUID().uuidString), kernel: "/usr/bin/true")
        store.service = ServiceController(registry: PreviewDaemonRegistry(status: .enabled), admin: PreviewAdmin(), env: env)
        func device(proxy: Bool, panel: Bool, accounts: [JSONValue] = []) {
            var s = SampleKernel.device.settings.objectValue ?? [:]
            if !proxy { s["proxy"] = nil }
            if panel {
                var control: [String: JSONValue] = ["http": .object(["listen": .string("127.0.0.1"), "listen_port": .number(7489)])]
                if !accounts.isEmpty { control["accounts"] = .array(accounts) }
                s["control"] = .object(control)
            }
            sample.respond(Methods.deviceGet.name, with: DeviceSettings(generation: 53, settings: .object(s)))
            // Any change reads the settings again.
            store.setDevice(["capture": s["capture"] ?? .null])
            spin(0.4)
        }
        let hash = "$argon2id$v=19$m=19456,t=2,p=1$c2FtcGxlc2FsdA$c2FtcGxlaGFzaHNhbXBsZWhhc2g"
        let accounts = [
            DeviceShape.account(username: "admin", hash: hash, level: "destructive"),
            DeviceShape.account(username: "phone", hash: hash, level: "test_traffic"),
            DeviceShape.account(username: "grafana", hash: hash, level: "read_only"),
        ]
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            model.page = .settings
            StandIn.model = model
            // The panel on before the window opens: a switch flipped offscreen draws in its old place.
            device(proxy: true, panel: true)
            let window = MainWindowView.makeWindow(model: model, settings: AppSettings())
            func shoot(_ file: String, width: CGFloat = 1040, height: CGFloat = 680) throws {
                window.setContentSize(NSSize(width: width, height: height))
                if appearance == .darkAqua {
                    window.appearance = NSAppearance(named: .aqua)
                    spin(0.3)
                }
                show(window, appearance: appearance)
                window.makeFirstResponder(nil)
                spin(0.8)
                try capture(window, to: out.appending(path: "\(file)-\(name).png"))
            }
            device(proxy: true, panel: true)
            if args.contains("--wash") {
                defer { WashSetting.shared.choice = .standard }
                let standard = Wash.standard.strength
                let choices: [(String, UInt32, Double)] = [
                    ("default", Wash.standard.color, standard), ("off", Wash.standard.color, 0), ("weakest", Wash.standard.color, Wash.weakest),
                    ("strongest", Wash.standard.color, 1),
                ] + WashPreset.allCases.dropFirst().flatMap { [($0.title, $0.rgb, standard), ("\($0.title)-strongest", $0.rgb, 1)] }
                let only = value("--only")?.split(separator: ",").map(String.init)
                for (choice, color, strength) in choices where only?.contains(choice) ?? true {
                    WashSetting.shared.choice = Wash(color: color, strength: strength)
                    for page in [Page.overview, .settings, .rules] {
                        model.page = page
                        try shoot("wash-\(choice)-\(page)")
                    }
                    try onPopover(AnyView(PopoverView(store: store, actions: .none)), appearance: appearance,
                                  to: out.appending(path: "wash-\(choice)-popover-\(name).png"))
                }
                window.orderOut(nil)
                model.detach()
                window.close()
                continue
            }
            try shoot("settings-normal")
            try shoot("settings-1000", width: 1000, height: 625)
            device(proxy: false, panel: false)
            try shoot("settings-off", width: 900, height: 562)
            device(proxy: true, panel: true, accounts: accounts)
            try shoot("settings-accounts", width: 1220, height: 720)
            window.orderOut(nil)
            model.detach()
            window.close()
            try onPopover(AnyView(CommandIntro()), appearance: appearance, to: out.appending(path: "settings-command-\(name).png"))
            // The accounts sheet, on its own: a sheet does not draw offscreen.
            try panel(PanelAccountsSheet(store: store), appearance, to: out.appending(path: "settings-accounts-sheet-\(name).png"))
            device(proxy: true, panel: true)
            try panel(PanelAccountsSheet(store: store), appearance, to: out.appending(path: "settings-add-account-\(name).png"))
            try render(
                SettingsPreview(store: store, display: .iconAndSpeed, topic: .subscriptions, compact: false),
                size: CGSize(width: 390, height: 116), appearance: appearance,
                to: out.appending(path: "settings-notification-\(name).png"))
        }
        StandIn.model = nil
        return
    }

    // The home page's layers in each sample case (`HomeScenario`).
    @MainActor func homeCases(_ sample: SampleKernel) throws {
        unclampWindows()
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model)
            let originalRange = model.range
            defer { model.range = originalRange }
            model.range = recordedHome ? .hour : .minute
            for scenario in recordedHome ? [.rule] : HomeScenario.allCases {
                window.setContentSize(NSSize(width: 1040, height: 680))
                if !recordedHome { sample.showHome(scenario) }
                try wait { await store.reloadSample() }
                model.page = .overview
                try wait { await model.loadInsight() }
                show(window, appearance: appearance)
                spin(0.6)
                let prefix = recordedHome ? "home-recorded" : "home"
                try capture(window, to: out.appending(path: "\(prefix)-\(scenario.rawValue)-\(name).png"))
                if scenario == .rule {
                    for (variant, width, height) in [("compact", 900, 540), ("wide", 1320, 840)] {
                        window.setContentSize(NSSize(width: width, height: height))
                        spin(0.6)
                        try capture(window, to: out.appending(path: "\(prefix)-\(variant)-\(name).png"))
                    }
                }
            }
            window.orderOut(nil)
            model.detach()
            window.close()
        }
        if !recordedHome { sample.showHome(.rule) }
    }
    if args.contains("--home"), let sample = connection as? SampleKernel {
        try homeCases(sample)
        return
    }

    // The shared conclusions sample at every level on the home page.
    @MainActor func levelsCases(_ sample: SampleKernel) throws {
        unclampWindows()
        sample.showHome(.levels)
        try wait { await store.reloadSample() }
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model)
            window.setContentSize(NSSize(width: 1040, height: 680))
            model.page = .overview
            try wait { await model.loadInsight() }
            func shoot(_ file: String) throws {
                show(window, appearance: appearance)
                spin(0.8)
                try capture(window, to: out.appending(path: "levels-\(file)-\(name).png"))
            }
            try shoot("home")
            model.noticesOpen = true
            try shoot("notices")
            model.noticesOpen = false
            spin(0.7)
            try panel(DeviceActivityPanel(model: model), appearance, to: out.appending(path: "levels-activity-\(name).png"))
            window.orderOut(nil)
            model.detach()
            window.close()
        }
        sample.showHome(.rule)
    }
    if args.contains("--levels"), let sample = connection as? SampleKernel {
        try levelsCases(sample)
        return
    }

    // A network's name: its menu open while the Wi-Fi name is not read yet, giving it a
    // name, named by its Wi-Fi name once allowed, and the insight page's network named.
    // The menu and the alert open in windows of their own, so they are drawn as stand-ins.
    @MainActor func networkCases(_ sample: SampleKernel) throws {
        unclampWindows()
        sample.showHome(.unnamed)
        try wait { await store.reloadSample() }
        guard let unnamed = store.info?.network else { return }
        var wifi = unnamed
        wifi.name = "home-5g"
        wifi.nameSource = .wifi
        wifi.wifiName = "home-5g"
        var mine = wifi
        mine.name = "家里"
        mine.nameSource = .user
        func use(_ network: NetworkIdentity) throws {
            guard var info = store.info else { return }
            info.network = network
            sample.respond(Methods.daemonInfo.name, with: info)
            try wait { await store.reloadSample() }
        }
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model)
            window.setContentSize(NSSize(width: 1040, height: 720))
            model.page = .overview
            try wait { await model.loadInsight() }
            func shoot(_ file: String) throws {
                show(window, appearance: appearance)
                spin(0.6)
                try capture(window, to: out.appending(path: "network-\(file)-\(name).png"))
            }
            func networkPanel(_ file: String, menu: Bool = false) throws {
                let input = model.homeInput().factsOnly
                let network = HomeLayers.network(input)
                let notes = HomeConclusions.lines(input.conclusions, current: input.info?.network?.id, names: input.networkNames)
                let view = OverviewNetworkDetails(model: model, network: network, notes: notes.filter { $0.place == .network })
                    .overlay(alignment: .topTrailing) {
                        if menu, let id = network.identity {
                            NetworkMenuStandIn(store: store, network: id).fixedSize().offset(x: -14, y: 43)
                        }
                    }
                try panel(view, appearance, to: out.appending(path: "network-\(file)-\(name).png"))
            }
            // Before the user answered: both items.
            try use(unnamed)
            store.wifiNameAccess.canAsk = true
            try networkPanel("menu", menu: true)
            // Answered: only renaming.
            store.wifiNameAccess.canAsk = false
            try networkPanel("menu-answered", menu: true)
            try shoot("rename")
            let url = out.appending(path: "network-rename-\(name).png")
            if let sheet = bitmap(
                AnyView(RenameAlertStandIn(placeholder: NetworkNames.fallback(unnamed), draft: "家里")),
                size: CGSize(width: 300, height: 190), appearance: NSAppearance(named: appearance)!)
            {
                try overlay(sheet, on: url, top: 52)
            }
            // Allowed: the Wi-Fi name; then the user's name.
            try use(wifi)
            try shoot("wifi")
            var longName = wifi
            longName.name = "Rivulet · 上海总部会议室外网 · 临时访客 Wi-Fi · Guest-Campus-AP-312"
            longName.nameSource = .user
            try use(longName)
            window.setContentSize(NSSize(width: 900, height: 540))
            try shoot("long")
            try networkPanel("long-detail")
            window.setContentSize(NSSize(width: 1040, height: 720))
            try use(mine)
            try shoot("named")
            // Named: its menu offers the Wi-Fi name back.
            try networkPanel("menu-named", menu: true)
            sample.showHome(.unnamed)
            window.orderOut(nil)
            model.detach()
        }
        StandIn.model = nil
        sample.showHome(.rule)
    }
    if args.contains("--network"), let sample = connection as? SampleKernel {
        try networkCases(sample)
        return
    }

    // The logs page: events of every kind with repeats folded, one opened, the kernel's
    // lines as they are, errors only, and a narrow window.
    if args.contains("--logs") || args.contains("--log-context") {
        unclampWindows()
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model)
            func shoot(_ file: String, width: CGFloat = 1200) throws {
                window.setContentSize(NSSize(width: width, height: args.contains("--log-context") ? 560 : 720))
                if appearance == .darkAqua {
                    window.appearance = NSAppearance(named: .aqua)
                    spin(0.3)
                }
                show(window, appearance: appearance)
                spin(1.0)
                try capture(window, to: out.appending(path: "\(file)-\(name).png"))
            }
            model.page = .logs
            guard let logs = model.logs else { return }
            spin(0.5)
            if args.contains("--log-context"), let error = logs.matching.first(where: { $0.0.level == .error }) {
                logs.least = .error
                try shoot("logs-filter", width: 1000)
                logs.showContext(around: error.0.seq)
                try shoot("logs-context", width: 1000)
                window.orderOut(nil)
                model.detach()
                window.close()
                continue
            }
            try shoot("logs-events")
            try shoot("logs-1000", width: 1000)
            // The four timeouts folded into one, opened.
            if let run = LogLine.fold(logs.matching).first(where: { $0.count > 2 }) { logs.expanded = [run.id] }
            try shoot("logs-expanded")
            logs.expanded = []
            logs.raw = true
            try shoot("logs-raw")
            logs.raw = false
            logs.least = .error
            try shoot("logs-errors")
            window.orderOut(nil)
            model.detach()
            window.close()
        }
        return
    }

    // The configuration page's subscriptions: one, one that is refused, and several.
    if args.contains("--sources"), let sample = connection as? SampleKernel {
        unclampWindows()
        // The file is as the kernel has it.
        if var view = sample.response(Methods.configGet.name, as: ConfigView.self) {
            let text = String(decoding: try JSONEncoder().encode(view.file.config), as: UTF8.self)
            try text.write(toFile: SampleKernel.configPath, atomically: true, encoding: .utf8)
            view.file.text = text
            sample.respond(Methods.configGet.name, with: view)
        }
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model)
            for state in SampleKernel.SourceCase.allCases {
                sample.respond(Methods.subscriptionList.name, with: SampleKernel.sources(state, now: Date()))
                model.page = .overview
                spin(0.2)
                model.page = .config
                window.setContentSize(NSSize(width: 1040, height: 680))
                show(window, appearance: appearance)
                spin(1.0)
                try capture(window, to: out.appending(path: "config-sources-\(state)-\(name).png"))
            }
            // Where 修改网址… leads.
            model.openConfigTarget(.sourceSettings("airport"))
            spin(1.0)
            try capture(window, to: out.appending(path: "config-sources-settings-\(name).png"))
            window.orderOut(nil)
            model.detach()
            window.close()
        }
        return
    }

    // The nodes page with the kernel's automatic groups in its list, and the configuration
    // page down to its history.
    if args.contains("--nodes-config") || args.contains("--profiles") {
        unclampWindows()
        let profiles = args.contains("--profiles")
        if profiles, let sample = connection as? SampleKernel,
           var view = sample.response(Methods.configGet.name, as: ConfigView.self) {
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
            let text = String(decoding: try encoder.encode(view.file.config), as: UTF8.self)
            try text.write(toFile: SampleKernel.configPath, atomically: true, encoding: .utf8)
            view.file.text = text
            sample.respond(Methods.configGet.name, with: view)
            if case .object(var other) = view.file.config {
                let node: JSONValue = .object(["name": .string("HK 03"), "type": .string("socks"),
                                               "server": .string("hk.example.com"), "server_port": .number(1080)])
                other["nodes"] = .array(Array(Profile.nodes(view.file.config).dropLast(2)) + [node])
                other["rules"] = .array(Array(Profile.rules(view.file.config).dropLast()))
                other["final"] = .string("direct")
                sample.respond(Methods.profileRead.name, with: String(decoding: try encoder.encode(JSONValue.object(other)), as: UTF8.self))
                // What the kernel answers about each of the two that are not in use.
                let plan = sample.response(Methods.configPlan.name, as: RivuletControl.Preview.self)
                for (name, generation) in [("测试", UInt64(12)), ("机场A", 31)] {
                    let config = JSONValue.object(other)
                    let managed = name == "机场A"
                    let file = managed ? JSONValue.object(["managed": .object(["url": .string("https://sub.example.com/clash")])]) : config
                    sample.respond(Methods.configGet.name, for: name, with: ConfigView(
                        config: config, file: FileLayer(config: file, fromFile: true, path: "/tmp/\(name).jsonc", profile: name, text: ""),
                        generation: generation, overlays: [], subscriptions: store.runtime?.subscriptions))
                    var checked = plan
                    checked?.baseGeneration = generation
                    checked?.findings = []
                    sample.respond(Methods.configPlan.name, for: name, with: checked)
                }
                var managed = SampleKernel.managed(now: Date())
                managed.name = "机场A"
                managed.failure = nil
                sample.respond(Methods.managedStatus.name, for: "机场A", with: managed)
            }
        }
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model)
            func shoot(_ file: String, width: CGFloat = 1200, height: CGFloat = 900) throws {
                window.setContentSize(NSSize(width: width, height: height))
                show(window, appearance: appearance)
                spin(1.0)
                try capture(window, to: out.appending(path: "\(file)-\(name).png"))
            }
            if !profiles {
                model.page = .nodes
                spin(0.5)
                try shoot("nodes-groups")
                if let nodes = model.nodes {
                    nodes.selection = "tokyo-naive"
                    try shoot("node-parameters", width: 1090, height: 680)
                    nodes.selection = "airport"
                    nodes.sourceTab = .settings
                    try shoot("source-settings", width: 1030, height: 675)
                }
            }
            model.page = .config
            spin(0.5)
            if profiles {
                try shoot("config-current", width: 1040, height: 680)
                if let config = model.config {
                    if let version = config.history.first(where: { $0.generation != config.generation }) {
                        try render(RevisionSheet(model: config, review: RevisionReview(model: config, entry: version)),
                            size: CGSize(width: 524, height: 410), appearance: appearance, to: out.appending(path: "config-revision-\(name).png"))
                    }
                    try render(EditorPane(model: config), size: CGSize(width: 765, height: 490),
                               appearance: appearance, to: out.appending(path: "config-source-\(name).png"))
                }
                model.config?.view("测试")
                try shoot("config-compare", width: 990, height: 660)
                model.config?.view("机场A")
                try shoot("other-subscription", width: 1040, height: 680)
                model.openConfigTarget(.rules(.rules), of: "测试")
                try shoot("other-rules", width: 1040, height: 680)
                model.rules?.open(0)
                model.rules?.editing?.draft.outbound = "direct"
                try shoot("other-rule-editor", width: 1040, height: 680)
                model.rules?.editing = nil
                model.rules?.tab = .ruleSets
                try shoot("other-rule-sets", width: 1040, height: 680)
                model.openConfigTarget(.members(.all), of: "测试")
                try shoot("other-nodes", width: 1040, height: 680)
                model.nodes?.selection = "hk-naive"
                try shoot("other-node-editor", width: 1040, height: 680)
                model.nodes?.selection = nil
                model.openConfigTarget(.members(.source("airport")), of: "测试")
                try shoot("other-source", width: 1040, height: 680)
                model.openConfigTarget(.members(.group("proxy")), of: "测试")
                try shoot("other-group", width: 1040, height: 680)
                model.nodes?.selection = "proxy"
                try shoot("other-group-editor", width: 1040, height: 680)
                model.nodes?.selection = nil
                model.page = .config
                spin(0.5)
                if let sample = connection as? SampleKernel,
                   let list = sample.response(Methods.profileList.name, as: [ProfileInfo].self),
                   let view = sample.response(Methods.configGet.name, as: ConfigView.self) {
                    // The subscription in use instead.
                    sample.respond(Methods.profileList.name, with: list.map { p in
                        var p = p
                        p.current = p.source != nil
                        return p
                    })
                    var managed = SampleKernel.managed(now: Date())
                    managed.name = "机场A"
                    managed.failure = nil
                    sample.respond(Methods.managedStatus.name, with: managed)
                    var followed = view
                    followed.file.profile = "机场A"
                    sample.respond(Methods.configGet.name, with: followed)
                    sample.push(.managedPending(ManagedPending(reason: "")))
                    model.config?.view("机场A")
                    model.config?.retryRefresh()
                    try shoot("config-subscription", width: 1040, height: 680)
                    sample.respond(Methods.profileList.name, with: list)
                    sample.respond(Methods.configGet.name, with: view)
                    sample.respond(Methods.managedStatus.name, with: ManagedStatus?.none)
                    sample.push(.managedPending(ManagedPending(reason: "")))
                }
            } else {
                try shoot("config-history", height: 1400)
            }
            window.orderOut(nil)
            model.detach()
            window.close()
        }
        return
    }

    // A configuration not in use with its own versions, and how it looks while it is put to
    // use: from its page, then from its rules.
    if args.contains("--profile-use"), let sample = connection as? SampleKernel {
        unclampWindows()
        sample.showProfiles()
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model)
            window.setContentSize(NSSize(width: 990, height: 760))
            model.page = .config
            show(window, appearance: appearance)
            guard let config = model.config else { continue }
            config.view("测试")
            spin(1.0)
            try capture(window, to: out.appending(path: "unused-history-\(name).png"))
            if let entry = config.versions.entries.last {
                try render(RevisionSheet(model: config, review: RevisionReview(model: config, entry: entry)),
                    size: CGSize(width: 524, height: 410), appearance: appearance, to: out.appending(path: "unused-revision-\(name).png"))
            }
            // Drawing one takes longer than a state lasts: a switch for each.
            for (at, wait) in [("working", 0.35), ("used", 0.7), ("after", 2.4)] {
                config.view("测试")
                spin(0.8)
                config.switchProfile("测试")
                spin(wait)
                try capture(window, to: out.appending(path: "use-\(at)-\(name).png"))
                spin(2.0)
                model.openConfigTarget(.rules(.rules), of: "日常")
                spin(0.8)
                model.useOther()
                spin(wait)
                try capture(window, to: out.appending(path: "use-bar-\(at)-\(name).png"))
                spin(2.0)
                model.page = .config
                spin(0.5)
            }
            window.orderOut(nil)
            model.detach()
            window.close()
        }
        return
    }

    // The Tailscale page: as configured, the exit node chosen over the configuration, a
    // direct device's details docked, a relayed one's beside a narrow list, online only, not
    // logged in, a narrow window; the card's facts opened and the settings sheet.
    if args.contains("--tailscale"), let sample = connection as? SampleKernel {
        unclampWindows()
        spin(0.5)
        guard let chosen = store.tailscale.first else { return }
        var configured = chosen
        configured.exitNode = TailscaleExitNode(
            allowLanAccess: true, chosen: false, peer: "office-pc.example.ts.net", selector: "office-pc", usable: true)
        for i in configured.peers.indices where configured.peers[i].exitNode {
            configured.peers[i].exitNodeInUse = configured.peers[i].hostname == "office-pc"
        }
        let login = SampleKernel.tailscaleLogin
        func use(_ status: TailscaleStatus) {
            sample.respond(Methods.tailscaleStatus.name, with: [status])
            sample.respond(Methods.tailscaleSetExitNode.name, with: status)
            Task { await store.refreshTailscale() }
            spin(0.4)
        }
        sample.push(.taildropReceived(TaildropReceived(filename: "trip-notes.pdf", from: "macbook", name: "ts", size: 482_133)))
        spin(0.3)
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model)
            let page = model.tailscalePage
            func shoot(_ file: String, width: CGFloat = 1200, height: CGFloat = 760) throws {
                window.setContentSize(NSSize(width: width, height: height))
                if appearance == .darkAqua {
                    window.appearance = NSAppearance(named: .aqua)
                    spin(0.3)
                }
                show(window, appearance: appearance)
                spin(1.0)
                try capture(window, to: out.appending(path: "\(file)-\(name).png"))
            }
            model.page = .tailscale
            use(configured)
            try shoot("tailscale-normal")
            try shoot("tailscale-1000", width: 1000)
            page.more = true
            try shoot("tailscale-more")
            page.more = false
            use(chosen)
            try shoot("tailscale-exit-mismatch")
            // A direct device, pinged, with a file it sent: docked beside the list.
            sample.respond(
                Methods.tailscalePing.name,
                with: TailscalePingResult(directAddress: "203.0.113.20:41641", ip: "100.64.0.2", latencyMs: 3.4, peer: "macbook.example.ts.net"))
            if let mac = chosen.peers.first(where: { $0.hostname == "macbook" }) {
                page.selection = mac.id
                store.ping(mac, endpoint: "ts")
            }
            try shoot("tailscale-detail-direct", width: 1460)
            // A relayed one in the same window and at its narrowest width.
            sample.respond(
                Methods.tailscalePing.name,
                with: TailscalePingResult(ip: "100.64.0.7", latencyMs: 181.6, peer: "ipad.example.ts.net", relay: "tok"))
            if let ipad = chosen.peers.first(where: { $0.hostname == "ipad" }) {
                page.selection = ipad.id
                store.ping(ipad, endpoint: "ts")
            }
            try shoot("tailscale-detail-relay")
            try shoot("tailscale-detail-compact", width: 900, height: 510)
            page.selection = nil
            page.filter.scope = .relay
            try shoot("tailscale-relays", width: 1040, height: 680)
            page.filter.online = true
            try shoot("tailscale-online")
            page.filter.online = false
            var long = chosen
            long.node?.name = "production-macbook-developer-office-west.example.ts.net"
            long.exitNode?.peer = "singapore-office-gateway-backup-02.example.ts.net"
            long.configuredExitNode = "hongkong-office-primary-gateway-01.example.ts.net"
            long.peers[0].name = "customer-service-build-macbook-west.example.ts.net"
            use(long)
            try shoot("tailscale-long-names", width: 900, height: 540)
            use(login)
            try shoot("tailscale-login")
            use(chosen)
            window.orderOut(nil)
            model.detach()
            window.close()
            // The settings sheet, on its own: a sheet does not draw offscreen.
            let host = NSHostingController(
                rootView: EndpointSheet(store: store, endpoint: "ts", settings: AppSettings())
                    .background(Color(nsColor: .windowBackgroundColor)))
            let w = NSWindow(contentViewController: host)
            w.styleMask = [.borderless]
            show(w, appearance: appearance)
            spin(0.6)
            try capture(w, to: out.appending(path: "tailscale-settings-\(name).png"))
            w.orderOut(nil)
            w.contentViewController = nil
        }
        return
    }

    // The endpoints: the sidebar without any and with two, its + menu, the WireGuard page
    // working, not working here and with a peer open, each endpoint's form, a new
    // WireGuard endpoint's form, and the configuration page's file and socket.
    if args.contains("--endpoints"), let sample = connection as? SampleKernel {
        unclampWindows()
        var generation: UInt64 = 60
        // Reads the state, the configuration and the device settings again.
        func reload() {
            generation += 1
            sample.push(.configApplied(ConfigChange(generation: generation, source: .overlayAdded)))
            spin(0.6)
        }
        let config = sample.response(Methods.configGet.name, as: ConfigView.self)!
        let state = sample.response(Methods.stateGet.name, as: RuntimeState.self)!
        let tailscale = sample.response(Methods.tailscaleStatus.name, as: [TailscaleStatus].self)!
        var running = state
        running.components = [SampleKernel.wireGuardRunning()]
        var stats = sample.response(Methods.statsGet.name, as: Stats.self)!
        stats.outbounds.append(OutboundStats(activeFlows: 4, downloadedBytes: 1_240_000_000, name: "wg", uploadedBytes: 96_000_000))
        sample.respond(Methods.statsGet.name, with: stats)
        func endpoints(_ on: Bool) {
            sample.respond(Methods.configGet.name, with: on ? config : SampleKernel.withoutEndpoints(config))
        }
        func wireGuard(working: Bool) {
            sample.respond(Methods.deviceGet.name, with: working ? SampleKernel.wireGuardDevice : SampleKernel.device)
            sample.respond(Methods.stateGet.name, with: working ? running : state)
            reload()
        }
        func sheet(_ view: some View, _ file: String, _ appearance: NSAppearance.Name) throws {
            let host = NSHostingController(rootView: view.background(Color(nsColor: .windowBackgroundColor)))
            let w = NSWindow(contentViewController: host)
            w.styleMask = [.borderless]
            show(w, appearance: appearance)
            spin(0.8)
            try capture(w, to: out.appending(path: "\(file).png"))
            w.orderOut(nil)
            w.contentViewController = nil
        }
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model, settings: AppSettings())
            func shoot(_ file: String, width: CGFloat = 1200, height: CGFloat = 760) throws {
                window.setContentSize(NSSize(width: width, height: height))
                if appearance == .darkAqua {
                    window.appearance = NSAppearance(named: .aqua)
                    spin(0.3)
                }
                show(window, appearance: appearance)
                window.makeFirstResponder(nil)
                spin(1.0)
                try capture(window, to: out.appending(path: "\(file)-\(name).png"))
            }
            // No endpoints: no 网络 section.
            endpoints(false)
            wireGuard(working: false)
            model.page = .overview
            try shoot("endpoints-none")
            // Two: Tailscale and WireGuard, the WireGuard one not working here.
            endpoints(true)
            reload()
            model.open(endpoint: "wg")
            try shoot("wireguard-unavailable")
            wireGuard(working: true)
            try shoot("wireguard-normal")
            model.wireguardPage.selection = SampleKernel.wireGuardPeers[0]
            try shoot("wireguard-detail", width: 1460)
            try shoot("wireguard-detail-1000", width: 1000)
            model.wireguardPage.selection = nil
            // The + menu, drawn in its place over the sidebar (a menu does not draw offscreen).
            let menu = AnyView(
                GlassStandIns.sidebar(model)
                    .overlay(alignment: .bottomLeading) {
                        VStack(alignment: .leading, spacing: 0) {
                            ForEach(EndpointAddition.allCases, id: \.self) { item in
                                if item == .tailscaleOwnServer { Divider().padding(.horizontal, 10).padding(.vertical, 5) }
                                Text(item.title).font(.system(size: 13)).padding(.horizontal, 10).frame(height: 24)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .background(item == .tailscale ? Theme.accent : .clear, in: RoundedRectangle(cornerRadius: 5))
                                    .foregroundStyle(item == .tailscale ? Theme.onAccent : .primary)
                            }
                        }
                        .padding(5)
                        .frame(width: 190)
                        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 9))
                        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(.separator, lineWidth: 0.5))
                        .shadow(color: Theme.shadow.opacity(0.18), radius: 10, y: 4)
                        .padding(.leading, 20).padding(.bottom, 40)
                    }
                    .background(Color(nsColor: .underPageBackgroundColor)))
            if let rep = bitmap(menu, size: CGSize(width: 220, height: 640), appearance: NSAppearance(named: appearance)!),
                let png = rep.representation(using: .png, properties: [:])
            {
                let url = out.appending(path: "endpoints-add-menu-\(name).png")
                try png.write(to: url)
                print(url.path)
            }
            // Just added: its page, with the login open in the browser.
            sample.showTailscaleLogin()
            try wait { await store.refreshTailscale() }
            model.open(endpoint: "ts")
            try shoot("tailscale-login")
            sample.respond(Methods.tailscaleStatus.name, with: tailscale)
            try wait { await store.refreshTailscale() }
            // The configuration page: its file and the control socket.
            model.page = .config
            try shoot("config-location", height: 980)
            window.orderOut(nil)
            model.detach()
            window.close()
            // The forms.
            try sheet(EndpointSheet(store: store, endpoint: "wg"), "endpoint-form-wireguard-\(name)", appearance)
            try sheet(EndpointSheet(store: store, endpoint: "ts", settings: AppSettings()), "endpoint-form-tailscale-\(name)", appearance)
            try sheet(EndpointSheet(editor: EndpointEditor(store: store, new: EndpointKind.tailscale, ownServer: true)), "endpoint-add-own-server-\(name)", appearance)
            if let removal = EndpointEditor(store: store, endpoint: "ts").removal {
                try sheet(EndpointRemovalSheet(removal: removal), "endpoint-remove-\(name)", appearance)
            }
            let adding = EndpointEditor(store: store, new: "wireguard")
            if let conf = try? WireGuardConf.parse(SampleKernel.wireGuardConf) { adding.load(conf: conf, file: "office.conf") }
            try sheet(EndpointSheet(editor: adding), "endpoint-form-new-\(name)", appearance)
            wireGuard(working: false)
        }
        StandIn.model = nil
        return
    }

    // The toolbar in each of the four states, the system proxy options and the
    // menu bar popover with both switches on.
    if args.contains("--capture"), let sample = connection as? SampleKernel {
        func set(_ systemProxy: Bool, _ tun: Bool) {
            let status = SampleKernel.capture(
                desired: CaptureSettings(inbound: systemProxy ? "mixed-in" : nil, systemProxy: systemProxy, tun: tun))
            sample.respond(Methods.captureGet.name, with: status)
            sample.push(.captureChanged(CaptureChange(external: false, status: status)))
            spin(0.4)
        }
        let states: [(String, Bool, Bool)] = [("off", false, false), ("proxy", true, false), ("tun", false, true), ("both", true, true)]
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model)
            window.setContentSize(NSSize(width: 1100, height: 400))
            for (state, systemProxy, tun) in states {
                set(systemProxy, tun)
                show(window, appearance: appearance)
                spin(0.4)
                let url = out.appending(path: "toolbar-capture-\(state)-\(name).png")
                try capture(window, to: url)
                try cropTop(url, points: 52)
                if state == "tun" {
                    // Bring the traffic range picker up to the toolbar, where its
                    // segments used to overlap the capture buttons.
                    func detailScroll(_ view: NSView) -> NSScrollView? {
                        if let scroll = view as? NSScrollView, scroll.bounds.width > window.frame.width / 2 {
                            return scroll
                        }
                        for child in view.subviews {
                            if let scroll = detailScroll(child) { return scroll }
                        }
                        return nil
                    }
                    guard let root = window.contentView, let scroll = detailScroll(root) else {
                        throw CocoaError(.fileReadUnknown)
                    }
                    let clip = scroll.contentView
                    let top = clip.bounds.origin
                    clip.scroll(to: NSPoint(x: top.x, y: top.y + 45))
                    scroll.reflectScrolledClipView(clip)
                    spin(0.3)
                    let scrolled = out.appending(path: "toolbar-scrolled-\(name).png")
                    try capture(window, to: scrolled)
                    try cropTop(scrolled, points: 158)
                    clip.scroll(to: top)
                    scroll.reflectScrolledClipView(clip)
                }
            }
            window.orderOut(nil)
            model.detach()
            window.close()
            StandIn.model = nil
            set(true, false)
            try onPopover(
                AnyView(SystemProxyOptions(store: store)), appearance: appearance,
                to: out.appending(path: "capture-proxy-options-\(name).png"))
            set(true, true)
            try onPopover(
                AnyView(PopoverView(store: store, actions: .none)), appearance: appearance,
                to: out.appending(path: "popover-capture-\(name).png"))
        }
        return
    }

    // A focused standby run skips the general tour and its changes to the sample.
    let standbyOnly = args.contains("--standby") && connection is SampleKernel
    let rulesOnly = args.contains("--rules")
    for (name, appearance) in appearances where !standbyOnly {
        // The popover: its content on the system's popover material.
        let effect = NSVisualEffectView()
        effect.material = .popover
        effect.state = .active
        effect.blendingMode = .behindWindow
        effect.wantsLayer = true
        effect.layer?.cornerRadius = 12
        effect.layer?.masksToBounds = true
        let host = NSHostingView(rootView: PopoverView(store: store, actions: .none))
        let size = host.fittingSize
        host.frame = NSRect(origin: .zero, size: size)
        effect.frame = host.frame
        effect.addSubview(host)
        let pop = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        pop.contentView = effect
        pop.isOpaque = false
        pop.backgroundColor = .clear
        show(pop, appearance: appearance)
        if !rulesOnly && ProcessInfo.processInfo.environment["SKIP_POPOVER"] == nil {
            try capture(pop, to: out.appending(path: "popover\(suffix)-\(name).png"))
        }
        pop.orderOut(nil)

        let model = WindowModel(store: store)
        model.attach()
        StandIn.model = model
        let window = MainWindowView.makeWindow(model: model)
        for page in [Page.overview, .nodes, .connections, .rules, .diagnose, .config, .logs, .tailscale] {
            if rulesOnly && page != .rules { continue }
            model.page = page
            show(window, appearance: appearance)
            if page == .connections, let m = model.connections, let first = m.rows.first {
                m.selection = [first.record]
                spin(0.8)
            }
            if page == .diagnose && model.diagnose.result == nil {
                model.diagnose.target = "www.example.com"
                model.diagnose.run()
                spin(0.8)
            }
            try capture(window, to: out.appending(path: "\(page.rawValue)\(suffix)-\(name).png"))
            // At the window's smallest width too, where layouts break first; the
            // connections page with a connection chosen, so its details are open.
            if page != .overview {
                window.setContentSize(NSSize(width: 900, height: 680))
                show(window, appearance: appearance)
                spin(0.6)
                try capture(window, to: out.appending(path: "\(page.rawValue)-narrow\(suffix)-\(name).png"))
                window.setContentSize(NSSize(width: 1040, height: 680))
                show(window, appearance: appearance)
            }
            if page == .overview {
                // The other ranges of the traffic chart.
                for range in [TrafficRange.hour, .day] {
                    model.range = range
                    spin(0.6)
                    try capture(window, to: out.appending(path: "overview-\(range.rawValue)\(suffix)-\(name).png"))
                }
                model.range = .minute
            }
            if page == .diagnose && model.diagnose.result != nil {
                // Tall enough for the timeline; then only the capture changes.
                window.setContentSize(NSSize(width: 1040, height: 1080))
                show(window, appearance: appearance)
                try capture(window, to: out.appending(path: "diagnose-timeline\(suffix)-\(name).png"))
                model.diagnose.eventFilter = [.capture]
                spin(0.4)
                try capture(window, to: out.appending(path: "diagnose-capture\(suffix)-\(name).png"))
                model.diagnose.eventFilter = []
                window.setContentSize(NSSize(width: 1040, height: 680))
            }
            if page == .nodes, let m = model.nodes, store.summary.subscriptions.contains("airport") {
                // A node source: its nodes, then its cleaning steps.
                m.selection = "airport"
                m.sourceTab = .nodes
                show(window, appearance: appearance)
                spin(0.6)
                try capture(window, to: out.appending(path: "nodes-source\(suffix)-\(name).png"))
                for tab in NodesModel.SourceTab.allCases {
                    m.sourceTab = tab
                    // The inspector sits on glass, which does not draw offscreen; show it on its own.
                    let host = NSHostingController(
                        rootView: SourceInspector(model: m, tag: "airport").frame(width: 400, height: 900)
                            .background(Color(nsColor: .windowBackgroundColor)))
                    let w = NSWindow(contentViewController: host)
                    w.styleMask = [.borderless]
                    show(w, appearance: appearance)
                    spin(0.6)
                    try capture(w, to: out.appending(path: "source-\(tab.rawValue)\(suffix)-\(name).png"))
                    if tab == .cleaning {
                        // Edited: a renamed name and a new step, previewed by the kernel as typed.
                        m.cleaning[1].renames[1].replace = "日本"
                        var keep = CleaningStep(kind: .include)
                        keep.pattern = "HK|日本"
                        m.cleaning.append(keep)
                        let deadline = Date().addingTimeInterval(3)
                        while m.preview?.steps.count != m.cleaning.count && Date() < deadline { spin(0.05) }
                        spin(0.4)
                        try capture(w, to: out.appending(path: "source-cleaning-preview\(suffix)-\(name).png"))
                        m.resetCleaning()
                    }
                    w.orderOut(nil)
                    w.contentViewController = nil
                }
                m.sourceTab = .nodes
                m.selection = nil
            }
            if page == .nodes, let m = model.nodes, let c = store.nodes.first(where: { store.role($0.name) == .node }) {
                spin(0.4)
                m.selection = c.name
                show(window, appearance: appearance)
                spin(0.6)
                try capture(window, to: out.appending(path: "nodes-inspector\(suffix)-\(name).png"))
                // The inspector sits on glass, which does not draw offscreen; show it on its own.
                func pane(_ file: String, open: Bool = false) throws {
                    let host = NSHostingController(
                        rootView: ComponentEditor(model: m).frame(width: 380, height: 980)
                            .environment(\.editorDisclosuresOpen, open)
                            .background(Color(nsColor: .windowBackgroundColor)))
                    let w = NSWindow(contentViewController: host)
                    w.styleMask = [.borderless]
                    show(w, appearance: appearance)
                    spin(0.8)
                    try capture(w, to: out.appending(path: "\(file)\(suffix)-\(name).png"))
                    w.orderOut(nil)
                    w.contentViewController = nil
                }
                // An edited node: the password changed, so the plan says what it does.
                if var e = m.editing {
                    e.value["password"] = .string("a-new-password")
                    m.editing = e
                    m.schedulePlan()
                }
                try pane("node-editor")
                // Its more settings open: Naive always uses TLS, so there is no switch for it.
                try pane("node-editor-more", open: true)
                if let g = store.groups.first {
                    // A group is edited in the page's wide card: the whole window.
                    m.selection = g
                    show(window, appearance: appearance)
                    spin(0.8)
                    if ProcessInfo.processInfo.environment["GLASS_DEBUG"] != nil { print("group edit", g, m.editing?.type ?? "nil", m.editing?.original ?? "nil") }
                    try capture(window, to: out.appending(path: "group-editor\(suffix)-\(name).png"))
                    // Two of a source's nodes picked one at a time.
                    if var e = m.editing, let src = store.summary.subscriptions.first {
                        var draft = GroupRevision(e)
                        let names = store.members(src).map { NodeName.short($0, source: src) }
                        for name in names.prefix(3).dropFirst() {
                            let taken = draft.included(in: store).taken(of: src).contains(name)
                            try draft.setNodes([name], of: src, selected: !taken) { _ in names }
                        }
                        e = draft.updating(e)
                        m.editing = e
                        m.schedulePlan()
                        spin(3)
                        try capture(window, to: out.appending(path: "group-picks\(suffix)-\(name).png"))
                        // The source where the kernel leaves it in a customized configuration.
                        if let source = draft.rows.last {
                            draft.move(source.id, to: 1)
                            m.selection = nil
                            spin(0.3)
                            m.editing = ComponentEditing(
                                original: g, kind: .group, value: draft.updating(e).value, memberOf: [:], mode: .write, baseline: "")
                            spin(1)
                            try capture(window, to: out.appending(path: "group-places\(suffix)-\(name).png"))
                        }
                    }
                }
                m.beginNewNode(in: .all)
                spin(0.8)
                try capture(window, to: out.appending(path: "node-new\(suffix)-\(name).png"))
                m.editing = nil
                m.selection = nil
            }
            if page == .rules, let m = model.rules {
                if let sample = connection as? SampleKernel, rulesOnly {
                    sample.showRules(value("--sample").flatMap(RuleSample.init(rawValue:)) ?? .usual, count: value("--count").flatMap(Int.init))
                    try wait { await store.reloadSample() }
                    sample.push(.configApplied(ConfigChange(actor: "sample", generation: 5, source: .write)))
                    spin(0.5)
                    try capture(window, to: out.appending(path: "rules-list\(suffix)-\(name).png"))
                }
                // A destination in the search field, then the rule sets.
                m.search = "www.example.com"
                spin(0.8)
                try capture(window, to: out.appending(path: "rules-query\(suffix)-\(name).png"))
                if rulesOnly {
                    if let explanation = m.explanation {
                        let trace = RuleQueryCard(model: m, locate: {}).trace(explanation)
                        let panel = NSWindow(contentViewController: NSHostingController(rootView: trace.background(.background)))
                        panel.styleMask = [.borderless]
                        panel.isReleasedWhenClosed = false
                        show(panel, appearance: appearance)
                        try capture(panel, to: out.appending(path: "rules-trace-\(name).png"))
                        panel.close()
                    }
                    window.setContentSize(NSSize(width: 900, height: 680))
                    m.search = "https://long-hostname-for-testing-narrow-rule-search.example.com/health"
                    spin(0.8)
                    try capture(window, to: out.appending(path: "rules-query-narrow\(suffix)-\(name).png"))
                }
                m.search = ""
                // The details of a rule, then with a change that is not saved, then over the
                // list at the narrowest width.
                window.setContentSize(NSSize(width: 1040, height: 680))
                m.open(2)
                show(window, appearance: appearance)
                spin(0.8)
                try capture(window, to: out.appending(path: "rules-details\(suffix)-\(name).png"))
                m.editing?.draft.outbound = store.directOutbound
                spin(0.8)
                try capture(window, to: out.appending(path: "rules-changed\(suffix)-\(name).png"))
                window.setContentSize(NSSize(width: 900, height: 680))
                show(window, appearance: appearance)
                spin(0.6)
                try capture(window, to: out.appending(path: "rules-changed-narrow\(suffix)-\(name).png"))
                m.discard()
                m.close()
                window.setContentSize(NSSize(width: 1040, height: 680))
                // A new rule, empty and filled in.
                m.add()
                spin(0.8)
                try capture(window, to: out.appending(path: "rules-add\(suffix)-\(name).png"))
                m.type("news.example.org")
                m.editing?.draft.outbound = "proxy"
                spin(0.8)
                try capture(window, to: out.appending(path: "rules-add-way\(suffix)-\(name).png"))
                m.discard()
                m.tab = .ruleSets
                spin(0.6)
                try capture(window, to: out.appending(path: "rule-sets\(suffix)-\(name).png"))
                for (shot, set) in [("one", m.ruleSets.first?.name), ("new", nil)] {
                    m.openSet(set)
                    spin(0.6)
                    try capture(window, to: out.appending(path: "rule-sets-\(shot)\(suffix)-\(name).png"))
                    m.close()
                }
                m.tab = .rules
            }
            if page == .tailscale, let ts = store.tailscale.first, let peer = ts.peers.first(where: { $0.exitNode }) {
                store.ping(peer, endpoint: ts.name)
                spin(0.3)
                // The inspector sits on glass, which does not draw offscreen; show it on its own.
                let host = NSHostingController(
                    rootView: PeerDetail(model: TailscaleModel(store: store), status: ts, peer: peer) { _ in }.frame(width: 340, height: 860)
                        .background(Color(nsColor: .windowBackgroundColor)))
                let w = NSWindow(contentViewController: host)
                w.styleMask = [.borderless]
                show(w, appearance: appearance)
                spin(0.4)
                try capture(w, to: out.appending(path: "peer-inspector\(suffix)-\(name).png"))
                w.orderOut(nil)
                w.contentViewController = nil
            }
            if page == .overview {
                // At the narrowest the window allows, the tiles go two by two.
                window.setContentSize(NSSize(width: 900, height: 680))
                show(window, appearance: appearance)
                try capture(window, to: out.appending(path: "overview-narrow\(suffix)-\(name).png"))
                window.setContentSize(NSSize(width: 1040, height: 680))
            }
        }
        window.orderOut(nil)
        model.detach()
        window.close()
    }

    if rulesOnly { return }
    // Device capture changed outside Rivulet, in the toolbar and the popover.
    if !standbyOnly, let sample = connection as? SampleKernel {
        let desired = CaptureSettings(inbound: "mixed-in", systemProxy: true)
        let changed = SampleKernel.capture(desired: desired, actual: CaptureActual(systemProxy: false, tun: false))
        sample.respond(Methods.captureGet.name, with: changed)
        sample.push(.captureChanged(CaptureChange(external: true, status: changed)))
        spin(0.5)
        for (name, appearance) in appearances {
            let host = NSHostingView(rootView: PopoverView(store: store, actions: .none).background(.background))
            host.frame = NSRect(origin: .zero, size: host.fittingSize)
            let pop = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
            pop.contentView = host
            show(pop, appearance: appearance)
            try capture(pop, to: out.appending(path: "popover-capture-mismatch\(suffix)-\(name).png"))
            pop.orderOut(nil)
            let model = WindowModel(store: store)
            model.attach()
            let window = MainWindowView.makeWindow(model: model)
            show(window, appearance: appearance)
            try capture(window, to: out.appending(path: "overview-capture-mismatch\(suffix)-\(name).png"))
            window.orderOut(nil)
            model.detach()
            window.close()
        }
        let back = SampleKernel.capture(desired: SampleKernel.tunOnly)
        sample.respond(Methods.captureGet.name, with: back)
        sample.push(.captureChanged(CaptureChange(external: false, status: back)))
        spin(0.3)
        try importAndManaged(sample: sample, store: store, appearances: appearances, out: out)
    }

    // The settings page of the main window, tall enough for all its sections.
    let settings = AppSettings()
    @MainActor func settingsPage(_ file: String) throws {
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            model.page = .settings
            StandIn.model = model
            let window = MainWindowView.makeWindow(model: model, settings: settings)
            window.setContentSize(NSSize(width: 1040, height: 1240))
            show(window, appearance: appearance)
            spin(0.4)
            try capture(window, to: out.appending(path: "\(file)\(suffix)-\(name).png"))
            window.orderOut(nil)
            window.close()
            model.detach()
        }
        // Later windows have models of their own; no stale sidebar for them.
        StandIn.model = nil
    }
    // Stopping and updating without the password: the home page running and
    // on standby, the kernel group, and an update under way.
    if standbyOnly, let sample = connection as? SampleKernel {
        unclampWindows()
        var installed = ServiceEnvironment(
            bundledKernel: "/Applications/Rivulet.app/Contents/Helpers/rivulet", bundledBuild: "0.0.0+b",
            cliServiceInstalled: { true }, signingProblem: nil)
        installed.useSMAppService = false
        installed.command = .preview(in: FileManager.default.temporaryDirectory.appending(path: "rivulet-screenshots-command"), kernel: "/usr/bin/true")
        let service = ServiceController(
            registry: PreviewDaemonRegistry(status: .notRegistered), admin: PreviewAdmin(), env: installed)
        service.standbySetter = { on in try await sample.call(Methods.standbySet, Standby(standby: on)).standby }
        // An update that does not finish while the pictures are taken.
        service.updater = { _, _ in try await Task.sleep(for: .seconds(3600)) }
        store.service = service
        try wait { await store.reloadSample() }
        @MainActor func home(_ file: String, height: CGFloat = 720) throws {
            for (name, appearance) in appearances {
                let model = WindowModel(store: store)
                model.attach()
                StandIn.model = model
                let window = MainWindowView.makeWindow(model: model)
                window.setContentSize(NSSize(width: 1040, height: height))
                model.page = .overview
                show(window, appearance: appearance)
                spin(0.6)
                try capture(window, to: out.appending(path: "\(file)-\(name).png"))
                window.orderOut(nil)
                model.detach()
                window.close()
            }
            StandIn.model = nil
        }
        // The guide's last page, in a window too low for all of it.
        service.firstRun.mode = .tun
        service.firstRun.leave(.confirm)
        service.firstRun.apply(store)
        try home("guide-done", height: 540)
        service.firstRun.leave(.finished)
        try home("standby-running")
        service.set(false)
        while service.busy { spin(0.05) }
        spin(0.3)
        try home("standby-on")
        // The sample kernel reports no build: as an older kernel than the bundled one.
        service.kernelReported(build: "0.0.0+a")
        try settingsPage("standby-settings")
        service.set(true)
        while service.busy { spin(0.05) }
        spin(0.3)
        service.updateKernel()
        spin(0.2)
        try settingsPage("standby-updating")
        try home("standby-updating-home")
        return
    }

    try settingsPage("settings")
    try attentionList()

    // The service pane after an update the running kernel could not hand over: the new
    // kernel is installed, and a restart brings it in.
    let pretend = store.service
    var adminEnv = ServiceEnvironment(
        bundledKernel: "/Applications/Rivulet.app/Contents/Helpers/rivulet", bundledBuild: "0.0.0+b",
        cliServiceInstalled: { true }, signingProblem: nil)
    adminEnv.useSMAppService = false
    let handover = ServiceController(
        registry: PreviewDaemonRegistry(status: .notRegistered), admin: PreviewAdmin(failing: PreviewAdmin.handoverFailure),
        env: adminEnv)
    handover.kernelReported(build: "0.0.0+a")
    handover.updateKernel()
    while handover.busy { spin(0.05) }
    store.service = handover
    try settingsPage("settings-service-handover")
    store.service = pretend

    // The home page with the kernel stopped: a service switched off and no kernel to reach.
    let nowhere = FileManager.default.temporaryDirectory.appending(path: "rivulet-screenshots-none.sock").path
    let stopped = KernelStore(connection: RPCConnection(transport: UnixSocketTransport(path: nowhere)))
    stopped.service = ServiceController(
        registry: PreviewDaemonRegistry(status: .notRegistered), admin: PreviewAdmin(),
        env: ServiceEnvironment(
            bundledKernel: "/Applications/Rivulet.app/Contents/Helpers/rivulet", bundledBuild: nil,
            cliServiceInstalled: { false }, signingProblem: nil))
    stopped.start()
    // And before the first start: no configuration yet, so the guide.
    let fresh = KernelStore(connection: RPCConnection(transport: UnixSocketTransport(path: nowhere)))
    fresh.service = ServiceController(
        registry: PreviewDaemonRegistry(status: .notRegistered), admin: PreviewAdmin(),
        env: ServiceEnvironment(
            bundledKernel: "/Applications/Rivulet.app/Contents/Helpers/rivulet", bundledBuild: nil,
            cliServiceInstalled: { false }, signingProblem: nil, systemConfigExists: { false },
            existingConfig: { NSHomeDirectory() + "/.config/rivulet/config.jsonc" },
            example: "/Applications/Rivulet.app/Contents/Resources/examples/minimal.jsonc"))
    fresh.start()
    spin(0.5)
    for (store, file) in [(stopped, "overview-stopped"), (fresh, "overview-guide")] {
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            let window = MainWindowView.makeWindow(model: model)
            show(window, appearance: appearance)
            try capture(window, to: out.appending(path: "\(file)-\(name).png"))
            window.orderOut(nil)
            model.detach()
            window.close()
        }
    }
}

/// A table view taking focus asks for the double-click interval, which asks the HID event
/// system; without a login session (the test VM has none) that never answers and the
/// window never appears. Nothing here clicks: a fixed interval does.
func fixDoubleClickInterval() {
    guard let method = class_getClassMethod(NSEvent.self, #selector(getter: NSEvent.doubleClickInterval)) else { return }
    let fixed: @convention(block) (AnyObject) -> TimeInterval = { _ in 0.5 }
    method_setImplementation(method, imp_implementationWithBlock(fixed))
}

/// Draws `part` (a 2x bitmap) over the PNG at `url`, centred, `top` points from its top:
/// where a sheet comes down from the toolbar.
@MainActor
func overlay(_ part: NSBitmapImageRep, on url: URL, top: CGFloat) throws {
    // A PNG's own rep is not premultiplied, which a graphics context refuses: draw it
    // into a fresh one.
    guard let base = NSBitmapImageRep(data: try Data(contentsOf: url)),
        let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: base.pixelsWide, pixelsHigh: base.pixelsHigh, bitsPerSample: 8,
            samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0,
            bitsPerPixel: 0),
        let context = NSGraphicsContext(bitmapImageRep: rep)
    else { return }
    rep.size = base.size
    let size = NSSize(width: part.size.width, height: part.size.height)
    let rect = NSRect(
        x: (rep.size.width - size.width) / 2, y: rep.size.height - top - size.height, width: size.width, height: size.height)
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = context
    base.draw(in: NSRect(origin: .zero, size: base.size))
    part.draw(in: rect, from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
    NSGraphicsContext.restoreGraphicsState()
    guard let png = rep.representation(using: .png, properties: [:]) else { return }
    try png.write(to: url)
}

/// The alert that names a network, as macOS draws it: a stand-in, since the real one is a
/// sheet in a window of its own.
struct RenameAlertStandIn: View {
    let placeholder: String
    let draft: String

    var body: some View {
        VStack(spacing: 14) {
            Text(L("给网络起名")).font(.system(size: 13, weight: .bold)).foregroundStyle(Theme.t1)
            HStack {
                Text(draft.isEmpty ? placeholder : draft).font(.system(size: 13))
                    .foregroundStyle(draft.isEmpty ? Theme.t4 : Theme.t1)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 8).padding(.vertical, 5)
            .background(Theme.dialogField, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.accentColor.opacity(0.6), lineWidth: 2))
            HStack(spacing: 8) {
                Text(L("取消")).frame(maxWidth: .infinity).padding(.vertical, 6)
                    .background(Theme.line, in: Capsule())
                    .foregroundStyle(Theme.t1)
                Text(L("好")).frame(maxWidth: .infinity).padding(.vertical, 6)
                    .background(Color.accentColor, in: Capsule())
                    .foregroundStyle(Theme.onAccent)
            }
            .font(.system(size: 13))
        }
        .padding(18)
        .frame(width: 260)
        .background(Theme.dialog, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).strokeBorder(Theme.line, lineWidth: 0.5))
        .shadow(color: Theme.shadow.opacity(0.25), radius: 14, y: 6)
        .frame(width: 300, height: 190)
    }
}

/// Renders a view on its own, in a borderless window.
@MainActor
func render(_ view: some View, size: CGSize, appearance: NSAppearance.Name, to url: URL) throws {
    let host = NSHostingController(rootView: view.frame(width: size.width, height: size.height).background(Color(nsColor: .windowBackgroundColor)))
    let w = NSWindow(contentViewController: host)
    w.isReleasedWhenClosed = false
    w.styleMask = [.borderless]
    show(w, appearance: appearance)
    spin(0.5)
    defer { w.close() }
    try capture(w, to: url)
    w.contentViewController = nil
}

/// The import sheet with each kind of preview, a configuration managed by a provider (and
/// waiting for its first download), a diagnosis that fails, and the home page's first-use box.
@MainActor
func importAndManaged(sample: SampleKernel, store: KernelStore, appearances: [(String, NSAppearance.Name)], out: URL, onlyImport: Bool = false) throws {
    for (name, appearance) in appearances {
        let full = ImportModel(store: store)
        full.input = "https://example.com/profile"
        full.previewInput()
        while full.busy { spin(0.05) }
        try render(ImportSheet(model: full) {}, size: CGSize(width: 570, height: 300), appearance: appearance, to: out.appending(path: "import-config-\(name).png"))
        // What the preview lists under 跳过的 3 项 when opened.
        try render(
            SkippedList(lines: ImportPlan.skippedLines(SampleKernel.importPreview)).padding(20), size: CGSize(width: 520, height: 120),
            appearance: appearance, to: out.appending(path: "import-skipped-\(name).png"))
        let nodes = ImportModel(store: store)
        sample.respond(Methods.configImport.name, with: "not a configuration")
        nodes.input = "naive+https://alice:secret@tokyo.example.com:443#tokyo\nnaive+https://alice:secret@hk.example.com:443#hk"
        nodes.previewInput()
        while nodes.busy { spin(0.05) }
        sample.respond(Methods.configImport.name, with: SampleKernel.importPreview)
        try render(ImportSheet(model: nodes) {}, size: CGSize(width: 570, height: 428), appearance: appearance, to: out.appending(path: "import-nodes-\(name).png"))
    }

    if onlyImport { return }
    // Managed by a provider: the toolbar's mark, the home page's card, the configuration
    // page with 更新 and 接管; then waiting for the first download.
    for pending in [false, true] {
        sample.respond(Methods.managedStatus.name, with: SampleKernel.managed(now: Date(), pending: pending))
        sample.push(.managedPending(ManagedPending(reason: "")))
        spin(0.5)
        for (name, appearance) in appearances {
            let model = WindowModel(store: store)
            model.attach()
            let window = MainWindowView.makeWindow(model: model)
            show(window, appearance: appearance)
            spin(0.4)
            try capture(window, to: out.appending(path: "overview-managed\(pending ? "-pending" : "")-\(name).png"))
            if !pending {
                model.page = .config
                show(window, appearance: appearance)
                spin(0.6)
                try capture(window, to: out.appending(path: "config-managed-\(name).png"))
            }
            window.orderOut(nil)
            model.detach()
            window.close()
        }
    }
    sample.respond(Methods.managedStatus.name, with: ManagedStatus?.none)
    sample.push(.managedPending(ManagedPending(reason: "")))
    spin(0.4)

    // A destination that does not resolve: the failed step opens with its details.
    var failed = SampleKernel.diagnosis(now: Date())
    failed.target = "intranet.example:443"
    failed.dns = DiagnoseStep2(
        assumptions: [], elapsedMs: 5_004,
        failure: DiagnoseFailure(
            class: .timeout, code: .dnsTimeout, message: "A and AAAA lookups timed out after 5s", params: ["timeout_ms": .number(5_000)]),
        result: DiagnoseDns(
            addresses: [], origin: .route,
            queries: [
                DiagnoseDnsQuery(
                    addresses: [], failure: DiagnoseFailure(class: .timeout, code: .dnsTimeout, message: "timed out after 5s", params: ["timeout_ms": .number(5_000)]),
                    queryType: "A", server: "cloudflare", servers: ["cloudflare"]),
                DiagnoseDnsQuery(
                    addresses: [], failure: DiagnoseFailure(class: .timeout, code: .dnsTimeout, message: "timed out after 5s", params: ["timeout_ms": .number(5_000)]),
                    queryType: "AAAA", server: "cloudflare", servers: ["cloudflare"]),
            ]))
    failed.probe = DiagnoseStep4(assumptions: [], code: .dnsNoAddresses, elapsedMs: 0, params: [:], skipped: "the destination has no address")
    sample.respond(Methods.diagnoseRun.name, with: failed)
    for (name, appearance) in appearances {
        let model = WindowModel(store: store)
        model.attach()
        model.diagnose.target = "intranet.example"
        model.diagnose.run()
        let window = NSWindow(contentRect: .zero, styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentViewController = NSHostingController(rootView: ExamineSheet(window: model).background(.background))
        show(window, appearance: appearance)
        spin(0.6)
        try capture(window, to: out.appending(path: "diagnose-failed-\(name).png"))
        window.orderOut(nil)
        model.detach()
        window.close()
    }

    // First use: a configuration without nodes.
    let empty = SampleKernel()
    let bare: JSONValue = .object([
        "final": .string("direct"),
    ])
    empty.respond(
        Methods.configGet.name,
        with: ConfigView(
            config: bare, file: FileLayer(config: bare, fromFile: true, path: SampleKernel.configPath, text: "{}"), generation: 1, overlays: []))
    let fresh = KernelStore(connection: empty)
    fresh.start()
    let deadline = Date().addingTimeInterval(5)
    while fresh.runtime == nil && Date() < deadline { spin(0.05) }
    spin(0.5)
    for (name, appearance) in appearances {
        let model = WindowModel(store: fresh)
        model.attach()
        let window = MainWindowView.makeWindow(model: model)
        show(window, appearance: appearance)
        spin(0.5)
        try capture(window, to: out.appending(path: "overview-start-\(name).png"))
        window.orderOut(nil)
        model.detach()
        window.close()
    }
}

/// The status item in the states it shows, each in a strip of menu bar over a light and a
/// dark wallpaper, beside the system's battery and clock for scale; and the right-click
/// menu. A menu cannot be drawn offscreen, so it opens for a moment at the screen's
/// corner and its window is drawn into the PNG.
@MainActor
func menuBar(store: KernelStore, out: URL) throws {
    typealias Look = MenuBarLook
    let rows: [(String, MenuBarDisplay, Look, String, String, CGFloat)] = [
        (L("规则模式"), .iconAndSpeed, Look(connected: true, attention: false, mark: .none), MenuBarSpeed.format(2.64e6), MenuBarSpeed.format(259e3), 24),
        (L("全局模式"), .iconAndSpeed, Look(connected: true, attention: false, mark: .global), MenuBarSpeed.format(123e6), MenuBarSpeed.format(12.3e6), 24),
        (L("直连模式"), .iconAndSpeed, Look(connected: true, attention: false, mark: .direct), MenuBarSpeed.format(4.21e6), MenuBarSpeed.format(96e3), 24),
        (L("需要处理"), .iconAndSpeed, Look(connected: true, attention: true, mark: .none), MenuBarSpeed.format(0), MenuBarSpeed.format(0), 24),
        (TextTable.text(.word, "io_kind.not connected"), .iconAndSpeed, Look(connected: false, attention: false, mark: .none), MenuBarSpeed.format(0), MenuBarSpeed.format(0), 24),
        (L("只显示图标"), .icon, Look(connected: true, attention: false, mark: .none), "", "", 24),
        (L("只显示图标 · 全局 · 需要处理"), .icon, Look(connected: true, attention: true, mark: .global), "", "", 24),
        (L("只显示网速"), .speed, Look(connected: true, attention: false, mark: .none), MenuBarSpeed.format(1.02e6), MenuBarSpeed.format(33e3), 24),
        (L("刘海屏的菜单栏"), .iconAndSpeed, Look(connected: true, attention: false, mark: .none), MenuBarSpeed.format(2.64e6), MenuBarSpeed.format(259e3), 37),
    ]
    for (name, appearance, wallpaper) in [
        ("light", NSAppearance.Name.aqua, [NSColor(Theme.wallpaperStart), NSColor(Theme.wallpaperEnd)]),
        ("dark", .darkAqua, [NSColor(Theme.wallpaperStart), NSColor(Theme.wallpaperEnd)]),
    ] {
        let width: CGFloat = RivuletLanguage.current == .zh ? 520 : 640
        let gap: CGFloat = 6
        let height = rows.reduce(0) { $0 + $1.5 + gap } + gap
        let root = GradientView(frame: NSRect(x: 0, y: 0, width: width, height: height), colors: wallpaper)
        var y = height - gap
        for (title, display, look, down, up, h) in rows {
            y -= h
            let strip = NSView(frame: NSRect(x: 0, y: y, width: width, height: h))
            let label = NSTextField(labelWithString: title)
            label.font = .menuBarFont(ofSize: 0)
            label.sizeToFit()
            label.setFrameOrigin(NSPoint(x: 12, y: ((h - label.frame.height) / 2).rounded()))
            strip.addSubview(label)
            // From the right: the clock, the battery, then Rivulet.
            let clock = NSTextField(labelWithString: L("11月29日 周六 9:41"))
            clock.font = .menuBarFont(ofSize: 0)
            clock.sizeToFit()
            var x = width - 12 - clock.frame.width
            clock.setFrameOrigin(NSPoint(x: x, y: ((h - clock.frame.height) / 2).rounded()))
            strip.addSubview(clock)
            let battery = NSImageView(image: NSImage(systemSymbolName: "battery.100percent", accessibilityDescription: nil)!)
            battery.symbolConfiguration = .init(pointSize: 15, weight: .regular)
            battery.contentTintColor = .labelColor
            battery.sizeToFit()
            x -= 12 + battery.frame.width
            battery.setFrameOrigin(NSPoint(x: x, y: ((h - battery.frame.height) / 2).rounded()))
            strip.addSubview(battery)
            let item = MenuBarPreview.item(display: display, look: look, down: down, up: up, height: h)
            x -= 8 + item.frame.width
            item.setFrameOrigin(NSPoint(x: x, y: 0))
            strip.addSubview(item)
            root.addSubview(strip)
            y -= gap
        }
        let window = NSWindow(contentRect: root.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = root
        show(window, appearance: appearance)
        try capture(window, to: out.appending(path: "menubar-\(name).png"))
        window.orderOut(nil)
    }

    let settings = AppSettings(defaults: UserDefaults(suiteName: "rivulet-screenshots") ?? .standard)
    for (name, appearance) in [("light", NSAppearance.Name.aqua), ("dark", .darkAqua)] {
        let menu = MenuBarPreview.menu(store: store, settings: settings)
        menu.appearance = NSAppearance(named: appearance)
        let file = out.appending(path: "menubar-menu-\(name).png")
        let open = OpenMenu(menu)
        let timer = Timer(timeInterval: 0.8, repeats: false) { _ in
            MainActor.assumeIsolated {
                // The menu's glass does not draw offscreen: the window server's picture of
                // this one window instead (screencapture, which needs the screen-recording
                // permission; without it the file shows only the desktop).
                if let window = NSApp.windows.first(where: { $0.isVisible && $0.className.contains("Menu") }) {
                    let shot = Process()
                    shot.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
                    shot.arguments = ["-x", "-o", "-l\(window.windowNumber)", file.path]
                    do {
                        try shot.run()
                        shot.waitUntilExit()
                        print(file.path)
                    } catch { open.failure = error }
                }
                open.menu.cancelTrackingWithoutAnimation()
            }
        }
        RunLoop.main.add(timer, forMode: .eventTracking)
        let screen = NSScreen.main?.visibleFrame ?? .zero
        menu.popUp(positioning: nil, at: NSPoint(x: screen.maxX - 320, y: screen.maxY - 4), in: nil)
        if let failure = open.failure { throw failure }
    }
}

/// The menu being captured, for the timer that runs while it tracks.
final class OpenMenu: @unchecked Sendable {
    let menu: NSMenu
    var failure: (any Error)?

    init(_ menu: NSMenu) { self.menu = menu }
}

/// A wallpaper for the menu bar strips: a diagonal gradient.
final class GradientView: NSView {
    let colors: [NSColor]

    init(frame: NSRect, colors: [NSColor]) {
        self.colors = colors
        super.init(frame: frame)
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    override func draw(_ dirtyRect: NSRect) {
        NSGradient(colors: colors)?.draw(in: bounds, angle: -20)
    }
}

try main()
