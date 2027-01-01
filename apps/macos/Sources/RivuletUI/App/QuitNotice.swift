import AppKit
import RivuletControl
import RivuletNotify
import UserNotifications

/// Quitting leaves the proxy running, and with the app goes all that shows it: the first time,
/// a notification says so and can stop it.
enum QuitNotice {
    static let id = "still_running"
    static let category = (id: id, titles: [L("停止")])
    static let toldKey = "toldStillRunning"

    /// Who asked the app to quit.
    enum Asked: Equatable {
        case user
        /// Logging out, restarting or shutting down.
        case system
        /// A newer copy taking this one's place.
        case successor

        init(_ event: NSAppleEventDescriptor?) {
            guard let event, event.eventID == AEEventID(kAEQuitApplication) else { self = .user; return }
            let sender = event.attributeDescriptor(forKeyword: AEKeyword(keySenderPIDAttr))
                .flatMap { NSRunningApplication(processIdentifier: $0.int32Value)?.bundleIdentifier }
            // The header calls the reason a parameter; loginwindow sends it as an attribute.
            let reason = event.attributeDescriptor(forKeyword: AEKeyword(kAEQuitReason)) ?? event.paramDescriptor(forKeyword: AEKeyword(kAEQuitReason))
            self = reason != nil ? .system
                : sender != nil && sender == Bundle.main.bundleIdentifier ? .successor : .user
        }
    }

    /// Whether to tell now; no more once it was told.
    static func isDue(capture: CaptureStatus?, asked: Asked, defaults: UserDefaults) -> Bool {
        asked == .user && (capture?.actual.systemProxy == true || capture?.actual.tun == true)
            && !defaults.bool(forKey: toldKey)
    }

    static var notification: PostedNotification {
        PostedNotification(
            id: id, title: TextTable.text(.message, "still_running"), body: "", level: .active, sound: false,
            category: id, thread: id, userInfo: [:])
    }

    /// Returns once the system has it: the app ends next. While the system lets the app notify
    /// nobody, which `add` does not say, it stays untold.
    static func post() async {
        let center = UNUserNotificationCenter.current(), n = notification
        guard isTold(await center.notificationSettings().authorizationStatus) else { return }
        guard (try? await center.add(UNNotificationRequest(identifier: n.id, content: n.content, trigger: nil))) != nil else { return }
        UserDefaults.standard.set(true, forKey: toldKey)
    }

    static func isTold(_ status: UNAuthorizationStatus) -> Bool { status == .authorized || status == .provisional }
}
