import RivuletControl
import RivuletKit
import UIKit
@preconcurrency import UserNotifications

/// The app's side of the notifications: the network extension posts what the kernel tells
/// (`AttentionPoster`); the app asks for permission, tells it itself in the foreground, and
/// opens what a tapped one is about, or does what its button says.
final class AppDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    /// What a tapped notification is about.
    enum Tapped: Sendable {
        case target(Attention.Action)
        /// Received files: the one saved under this name, `.` for the folder of several, or
        /// empty for those that wait in the kernel.
        case files(String)
        /// Nothing in particular.
        case none

        init(_ info: [AnyHashable: Any]) {
            if let name = info[PostedNotification.revealKey] as? String {
                self = .files(name)
            } else if let target = (info[PostedNotification.targetKey] as? String).flatMap(Attention.Action.init(encoded:)) {
                self = .target(target)
            } else {
                self = .none
            }
        }
    }

    /// Opens what a tapped notification is about; set by the app. The tap that started the
    /// app comes before that, and waits.
    @MainActor static var opened: (@MainActor (Tapped) -> Void)? {
        didSet {
            guard let opened, let waiting else { return }
            self.waiting = nil
            opened(waiting)
        }
    }
    @MainActor private static var waiting: Tapped?
    /// Stops letting a paired device look at this one; set by the app as it starts.
    @MainActor static var stopsAccess: (@MainActor (String) async -> Void)?
    /// Whether the app in front tells of the attention item with this key itself; set by the app.
    @MainActor static var told: (@MainActor (String) -> Bool)?

    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        UNUserNotificationCenter.current().delegate = self
        // For the extension's notifications as well.
        _ = SystemNotificationCenter(categories: [Attention.Action.looking])
        return true
    }

    /// The extension's notifications reach the app while it is in the foreground. What the
    /// app tells itself is not told twice: items in the ``NoticeLayer``, and files, which it
    /// takes at once (``AppModel/saved(_:from:url:)``). The rest is shown as it would be
    /// otherwise. The extension may be a moment ahead of the app's own events.
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        let key = notification.request.identifier
        let content = notification.request.content
        let shown: UNNotificationPresentationOptions = content.interruptionLevel == .passive ? [.list]
            : content.sound == nil ? [.banner, .list] : [.banner, .list, .sound]
        nonisolated(unsafe) let done = completionHandler
        guard !key.hasPrefix(Notifier.waitingPrefix) else { return done([]) }
        Task { @MainActor in
            for wait in [0, 200, 500] {
                try? await Task.sleep(for: .milliseconds(wait))
                if Self.told?(key) == true { return done([]) }
            }
            done(shown)
        }
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        nonisolated(unsafe) let done = completionHandler
        let info = response.notification.request.content.userInfo
        let action = (info[PostedNotification.actionKey] as? String).flatMap(Attention.Action.init(encoded:))
        if response.actionIdentifier == SystemNotificationCenter.buttonIDs.first, case .stopAccess(let id)? = action {
            Task { @MainActor in
                await Self.stopsAccess?(id)
                done()
            }
            return
        }
        let tapped = Tapped(info)
        DispatchQueue.main.async {
            if let opened = AppDelegate.opened { opened(tapped) } else { AppDelegate.waiting = tapped }
            done()
        }
    }
}
