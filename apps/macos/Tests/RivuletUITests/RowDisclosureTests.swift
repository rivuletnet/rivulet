import AppKit
import SwiftUI
import Testing

@testable import RivuletUI
@testable import RivuletViews

/// A click on the words of a disclosure row opens it, and one far to their right.
@MainActor @Suite(.serialized) struct RowDisclosureTests {
    @MainActor @Observable final class Shown {
        var open = false
        var over = false
    }

    private struct Row: View {
        @Bindable var shown: Shown
        var body: some View {
            RowDisclosure("跳过 7 项", isExpanded: $shown.open) { Text("内容") }
        }
    }

    enum Place: CaseIterable { case card, form, sheet }

    @Test(arguments: Place.allCases, [90.0, 330])
    func theWholeRowOpensIt(place: Place, x: Double) async throws {
        _ = NSApplication.shared
        let shown = Shown()
        let row = Row(shown: shown)
        let content = switch place {
        case .card: AnyView(VStack { row.padding(14); Spacer() })
        case .form: AnyView(Form { Section { row } }.formStyle(.grouped))
        case .sheet: AnyView(Color.clear.sheet(isPresented: .constant(true)) { VStack { row.padding(14); Spacer() }.frame(width: 400, height: 160) })
        }
        let window = NSWindow(contentRect: NSRect(x: -9000, y: -9000, width: 400, height: 160), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentViewController = NSHostingController(rootView: content.frame(width: 400, height: 160))
        window.orderFront(nil)
        defer { window.close() }
        var target: NSWindow? = window
        if place == .sheet {
            try #require(await until { window.attachedSheet != nil })
            target = window.attachedSheet
        }
        let host = try #require(target)
        host.contentView?.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(200))
        // The row is the first thing in each; its middle is where a form or a card puts it.
        let height = host.contentView?.bounds.height ?? 0
        for down in stride(from: 16.0, through: 44, by: 4) where !shown.open {
            for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
                let event = try #require(NSEvent.mouseEvent(
                    with: type, location: NSPoint(x: x, y: height - down), modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                    windowNumber: host.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
                host.sendEvent(event)
            }
            try await Task.sleep(for: .milliseconds(60))
        }
        #expect(shown.open)
    }

    /// The system's own is only in what makes the whole row of it.
    @Test func everyRowIsOne() throws {
        let sources = ConclusionsFixtureTests.root.appendingPathComponent("apps/macos/Sources")
        let files = FileManager.default.enumerator(at: sources, includingPropertiesForKeys: nil)?.compactMap { $0 as? URL } ?? []
        let raw = files.filter { $0.pathExtension == "swift" }
            .filter { (try? String(contentsOf: $0, encoding: .utf8))?.contains("DisclosureGroup(") == true }.map(\.lastPathComponent)
        #expect(raw.sorted() == ["NodeConnectionFields.swift", "RowDisclosure.swift"])
    }
}
