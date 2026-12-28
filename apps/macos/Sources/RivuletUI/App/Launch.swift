import AppKit

/// Who launched the app, which decides whether its window opens.
enum Launch: Equatable {
    /// From Finder, the Dock, Spotlight, a terminal.
    case user
    /// 登录时打开: the menu bar alone.
    case login
    /// A notification: what it opens opens the window.
    case notification

    /// To be read while `applicationDidFinishLaunching` runs: the event is gone after it.
    @MainActor init(_ launched: Notification) {
        self.init(
            event: NSAppleEventManager.shared().currentAppleEvent,
            notification: launched.userInfo?[NSApplication.launchUserNotificationUserInfoKey] != nil)
    }

    init(event: NSAppleEventDescriptor?, notification: Bool) {
        let atLogin = event?.eventID == AEEventID(kAEOpenApplication)
            && event?.paramDescriptor(forKeyword: AEKeyword(keyAEPropData))?.enumCodeValue == OSType(keyAELaunchedAsLogInItem)
        self = notification ? .notification : atLogin ? .login : .user
    }

    /// Whether the main window opens: an icon in the menu bar alone looks like nothing happened
    /// to who just opened the app. `asked` is `-openMainWindow`, when given.
    func opensWindow(asked: Bool?) -> Bool { asked ?? (self == .user) }
}
