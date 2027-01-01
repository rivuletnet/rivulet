import RivuletKit
import UIKit

/// Asks whether what a device nearby offers is wanted, over whatever page, sheet or alert is
/// open: in a window of its own, there only as long as the question.
@MainActor
final class ShareQuestion {
    private let sharing: Sharing
    private var shown: (offer: NearbyOffer, window: UIWindow)?

    init(_ sharing: Sharing) {
        self.sharing = sharing
        watch()
    }

    private func watch() {
        withObservationTracking { ask(sharing.offer) } onChange: { [weak self] in
            Task { @MainActor in self?.watch() }
        }
    }

    private func ask(_ offer: NearbyOffer?) {
        guard offer != shown?.offer else { return }
        if let window = shown?.window {
            shown = nil
            window.rootViewController?.dismiss(animated: true) { window.isHidden = true }
        }
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        guard let offer, let scene = scenes.first(where: { $0.activationState == .foregroundActive }) ?? scenes.first else { return }
        let window = UIWindow(windowScene: scene)
        window.windowLevel = .alert
        window.rootViewController = UIViewController()
        window.isHidden = false
        shown = (offer, window)
        let alert = UIAlertController(title: offer.title, message: offer.body, preferredStyle: .alert)
        for (title, accept) in [(phoneText("Decline"), false), (phoneText("Accept"), true)] {
            let action = UIAlertAction(title: title, style: accept ? .default : .cancel) { [weak self] _ in
                window.isHidden = true
                guard let self, shown?.offer == offer else { return }
                shown = nil
                sharing.answer(accept)
            }
            alert.addAction(action)
            if accept { alert.preferredAction = action }
        }
        window.rootViewController?.present(alert, animated: true)
    }
}
