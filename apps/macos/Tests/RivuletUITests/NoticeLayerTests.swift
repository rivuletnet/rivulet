import AppKit
import RivuletControl
import SwiftUI
import Testing

@testable import RivuletKit
@testable import RivuletViews

/// The notices lie over every page.
@MainActor
@Suite struct NoticeLayerTests {
    @Test func aClickBesideTheNoticesGoesToThePage() async throws {
        let size = CGSize(width: 900, height: 600)
        let model = WindowModel(store: KernelStore(connection: SampleKernel()))
        let host = NSHostingView(rootView: Color.gray.frame(width: size.width, height: size.height).overlay { NoticeLayer(model: model) })
        host.frame = CGRect(origin: .zero, size: size)
        let window = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = host
        defer { window.close() }
        host.layoutSubtreeIfNeeded()
        // An AppKit view found first would take the click for itself.
        for point in [CGPoint(x: 450, y: 300), CGPoint(x: 20, y: 20), CGPoint(x: 880, y: 580)] {
            let through = host.hitTest(point) === host
            #expect(through)
        }
    }
}
