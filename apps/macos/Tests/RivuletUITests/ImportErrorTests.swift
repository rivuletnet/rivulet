import AppKit
import SwiftUI
import Testing

@testable import RivuletKit
@testable import RivuletUI
@testable import RivuletViews

/// Why something typed cannot be imported stands under the field, not only the room for it.
@MainActor @Suite(.serialized) struct ImportErrorTests {
    static let missing = "缺开头的 https:// 或 http://"

    /// The words on a view as the user's screen reader has them.
    private func words(_ object: Any?) -> [String] {
        guard let object = object as? NSObject & NSAccessibilityProtocol else { return [] }
        let own = [object.accessibilityLabel(), object.accessibilityValue() as? String, object.accessibilityTitle()].compactMap { $0 }
        return own + (object.accessibilityChildren() ?? []).flatMap(words)
    }

    private func shown(_ view: some View) -> (window: NSWindow, words: () -> [String]) {
        // SwiftUI describes its views only once something asks for accessibility.
        NSApplication.shared.perform(NSSelectorFromString("accessibilitySetValue:forAttribute:"), with: true as NSNumber, with: "AXEnhancedUserInterface")
        let window = NSWindow(contentRect: NSRect(x: -9000, y: -9000, width: 600, height: 420), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: view)
        window.orderFront(nil)
        return (window, { words(window.contentView) })
    }

    @Test func theSheetSaysIt() async throws {
        let store = KernelStore(connection: SampleKernel())
        store.start()
        #expect(await until(.seconds(20)) { store.status.isOpen })
        let model = ImportModel(store: store)
        let (window, words) = shown(MacImport(model: model, close: {}))
        defer { window.close() }
        model.input = "192.0.2.1:8080/sub?token=a"
        #expect(await until(.seconds(20)) { words().contains(model.input) })
        model.previewInput()
        #expect(model.error == Self.missing)
        #expect(await until(.seconds(20)) { words().contains(Self.missing) })
        // What it is about was changed, and is wrong in the same way again.
        model.input = "192.0.2.1:8080/sub?token=b"
        #expect(await until(.seconds(20)) { !words().contains(Self.missing) })
        model.previewInput()
        #expect(await until(.seconds(20)) { words().contains(Self.missing) })
    }

    private struct Input: View {
        @Bindable var guide: FirstRun
        var body: some View { MacImportSource(text: $guide.text, busy: guide.loading, error: guide.error, open: {}, preview: {}) }
    }

    @Test func theGuideSaysIt() async throws {
        let service = ServiceController(
            registry: PreviewDaemonRegistry(status: .notRegistered), admin: PreviewAdmin(),
            env: ServiceEnvironment(bundledKernel: "/usr/bin/false", bundledBuild: nil, cliServiceInstalled: { false }, signingProblem: nil))
        let guide = service.firstRun
        let (window, words) = shown(Input(guide: guide))
        defer { window.close() }
        guide.text = "192.0.2.1:8080/sub?token=a"
        guide.preview(.text(guide.text), service: service)
        #expect(guide.error == Self.missing && !guide.loading)
        #expect(await until(.seconds(20)) { words().contains(Self.missing) })
        guide.text += "b"
        #expect(guide.error == nil)
    }
}
