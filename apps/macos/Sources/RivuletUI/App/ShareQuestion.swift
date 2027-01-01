import AppKit
import RivuletKit

/// Asks on the main window whether what a device nearby offers is wanted, over whatever sheet is
/// open there; gone once the other side takes it back.
@MainActor
package final class ShareQuestion {
    private let sharing: Sharing
    private let window: @MainActor () -> NSWindow?
    private var shown: (offer: NearbyOffer, alert: NSAlert)?

    package init(_ sharing: Sharing, on window: @escaping @MainActor () -> NSWindow?) {
        self.sharing = sharing
        self.window = window
        watch()
    }

    private func watch() {
        withObservationTracking { ask(sharing.offer) } onChange: { [weak self] in
            Task { @MainActor in self?.watch() }
        }
    }

    private func ask(_ offer: NearbyOffer?) {
        guard offer != shown?.offer else { return }
        if let asked = shown?.alert.window {
            shown = nil
            asked.sheetParent?.endSheet(asked, returnCode: .abort)
        }
        guard let offer, var parent = window() else { return }
        while let sheet = parent.attachedSheet { parent = sheet }
        let alert = NSAlert()
        alert.messageText = offer.title
        alert.informativeText = offer.body
        alert.addButton(withTitle: L("接收"))
        alert.addButton(withTitle: L("不要")).keyEquivalent = "\u{1b}"
        shown = (offer, alert)
        alert.beginSheetModal(for: parent) { [weak self] response in
            guard let self, shown?.offer == offer else { return }
            shown = nil
            sharing.answer(response == .alertFirstButtonReturn)
        }
    }
}
