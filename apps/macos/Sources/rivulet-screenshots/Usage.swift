import AppKit
import RivuletControl
import RivuletUI
import SwiftUI

/// What one page costs while it is open: the app's own event loop, and no accessibility
/// client, which would make SwiftUI describe every view.
///
///   rivulet-screenshots --usage links|discoveries|main --socket <path>
///       [--alone] [--hidden] [--scroll] [--size 1000x680] [--seconds 20]
///
/// `--alone` closes the main window first, `--hidden` says that nobody sees the insight window,
/// `--scroll` goes through the list from end to end, a few rows a frame, and says what a frame took.
@MainActor
func usage(_ page: String, store: KernelStore, size: NSSize, seconds: Double, alone: Bool, hidden: Bool, scroll: Bool) {
    let model = WindowModel(store: store)
    let main = MainWindowView.makeWindow(model: model, settings: AppSettings(defaults: UserDefaults(suiteName: "rivulet-usage")!))
    model.attach()
    func place(_ window: NSWindow) {
        window.setFrameOrigin(NSPoint(x: -5000, y: -5000))
        window.makeKeyAndOrderFront(nil)
    }
    if !alone { place(main) }
    var insight: NSWindow?
    if page != "main" {
        model.insightDetached = true
        let window = InsightWorkspace.makeWindow(model)
        window.setContentSize(size)
        place(window)
        model.visit(page == "links" ? .links : .discoveries)
        model.insightSeen = !hidden
        if alone { main.contentViewController = nil }
        insight = window
    }
    func used() -> Double {
        var use = rusage()
        getrusage(RUSAGE_SELF, &use)
        return Double(use.ru_utime.tv_sec + use.ru_stime.tv_sec) + Double(use.ru_utime.tv_usec + use.ru_stime.tv_usec) / 1e6
    }
    func after(_ delay: Double, _ work: @escaping @MainActor () -> Void) {
        Timer.scheduledTimer(withTimeInterval: delay, repeats: false) { _ in MainActor.assumeIsolated(work) }
    }
    func list(in view: NSView?) -> NSScrollView? {
        if let scroll = view as? NSScrollView, scroll.documentView is NSTableView { return scroll }
        return view?.subviews.lazy.compactMap(list).first
    }
    var frames: [Double] = []
    func run(_ list: NSScrollView) {
        var step: CGFloat = 90
        Timer.scheduledTimer(withTimeInterval: 1.0 / 120, repeats: true) { _ in
            MainActor.assumeIsolated {
                let start = CACurrentMediaTime(), clip = list.contentView
                let end = (list.documentView?.frame.height ?? 0) - clip.bounds.height
                if clip.bounds.minY + step > end || clip.bounds.minY + step < 0 { step = -step }
                clip.scroll(to: NSPoint(x: 0, y: clip.bounds.minY + step))
                list.reflectScrolledClipView(clip)
                list.window?.displayIfNeeded()
                CATransaction.flush()
                frames.append((CACurrentMediaTime() - start) * 1000)
            }
        }
    }
    // The first seconds load the page.
    after(8) {
        let before = used(), start = Date()
        if scroll, let list = list(in: insight?.contentView) { run(list) }
        after(seconds) {
            let cpu = (used() - before) / -start.timeIntervalSinceNow * 100
            let memory = Double(WindowModel.ownFootprint() ?? 0) / 1_048_576
            let rows = model.connections?.rows.count ?? 0
            print("\(page)\(alone ? " alone" : "")\(hidden ? " hidden" : "") \(Int(size.width))x\(Int(size.height)) "
                + "\(rows) connections: CPU \(String(format: "%.1f", cpu))%, \(String(format: "%.0f", memory)) MB")
            if !frames.isEmpty {
                let times = frames.sorted()
                func at(_ part: Double) -> String { String(format: "%.1f", times[min(times.count - 1, Int(Double(times.count) * part))]) }
                print("\(frames.count) frames of 90 points: median \(at(0.5)) ms, 99% \(at(0.99)) ms, longest \(at(1)) ms")
            }
            exit(0)
        }
    }
    NSApp.run()
}
