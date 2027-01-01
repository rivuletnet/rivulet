import RivuletControl
import RivuletNotify
import SwiftUI
@preconcurrency import UserNotifications

// The notification settings' parts both apps show.

/// Whether the system lets notifications through at all.
package struct NotificationPermissionLabel: View {
    let status: UNAuthorizationStatus

    package init(status: UNAuthorizationStatus) {
        self.status = status
    }

    package var body: some View {
        switch status {
        case .denied:
            Label(L("系统已关闭"), systemImage: "bell.slash").foregroundStyle(Theme.reject)
                .help(L("系统设置 › 通知 › Rivulet"))
        case .notDetermined: Text(L("尚未授权"))
        case .provisional: Text(L("静默送达"))
        case .authorized, .ephemeral: Text(L("系统已允许"))
        @unknown default: EmptyView()
        }
    }
}

/// Whether the app may notify. It is asked for where the user is told what for: a tap in the
/// first use, on the home page or in the settings has the system ask.
public enum NotificationPermission {
    /// Asks the first time only: the system shows its prompt once.
    public static func askOnce() async {
        guard await undecided else { return }
        _ = try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound])
    }

    #if os(macOS)
    /// The system's own page about this app's notifications, the only place that turns them on
    /// again once they were refused.
    @MainActor package static func openSystemSettings() {
        let pane = "x-apple.systempreferences:com.apple.Notifications-Settings.extension?id=" + (Bundle.main.bundleIdentifier ?? "")
        if let url = URL(string: pane) { NSWorkspace.shared.open(url) }
    }
    #endif

    /// Kept once the user was offered them: in the first use or on the home page.
    public static let offeredKey = "notifications.offered"

    /// The system has not asked yet.
    public static var undecided: Bool {
        get async { await status == .notDetermined }
    }

    /// Outside an app, as in the tests, there is nobody to ask.
    public static var status: UNAuthorizationStatus {
        get async {
            guard SystemNotificationCenter.available else { return .authorized }
            return await UNUserNotificationCenter.current().notificationSettings().authorizationStatus
        }
    }

    public static var granted: Bool {
        get async {
            let status = await status
            return status == .authorized || status == .provisional
        }
    }
}

/// Whoever left the first use before its last step, or had Rivulet before there was one, is
/// offered the notifications on the home page, once: a tap has the system ask, the cross ends it.
public struct NotificationOffer: View {
    /// Whether to show it, for the samples; nil asks the system.
    let sample: Bool?
    @AppStorage(NotificationPermission.offeredKey) private var offered = false
    @State private var open = false

    public init(sample: Bool? = nil) { self.sample = sample }

    public var body: some View {
        Group {
            if open && !offered {
                HStack(spacing: 4) {
                    Button {
                        offered = true
                        Task { await NotificationPermission.askOnce() }
                    } label: {
                        Label(TextTable.text(.message, "notify_problems"), object: .notifications).font(.overview(13, .subheadline, weight: .medium))
                            #if os(iOS)
                            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                            #else
                            .frame(height: 32)
                            #endif
                            .contentShape(Rectangle())
                    }
                    Button(L("不用了"), systemImage: "xmark") { offered = true }
                        .labelStyle(.iconOnly).font(.overview(11, .footnote, weight: .semibold)).foregroundStyle(Theme.t3)
                        #if os(iOS)
                        .frame(width: 44, height: 44)
                        #else
                        .frame(width: 28, height: 32).help(L("不用了"))
                        #endif
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain).padding(.leading, 18).padding(.trailing, 4)
                .workspaceGlass(Capsule())
                .padding(.horizontal, 14).padding(.bottom, 4)
            }
        }
        .task { if let sample { open = sample } else { open = await NotificationPermission.undecided } }
    }
}

extension NotificationTopic {
    package var glyph: Glyph {
        switch self {
        case .nodes: AppObject.node.glyph
        case .network: AppObject.network.glyph
        case .capture: AppObject.capture.glyph
        case .subscriptions: AppObject.subscription.glyph
        case .ruleSets: AppObject.ruleSet.glyph
        case .tailscale: AppObject.tailscale.glyph
        case .tellsWhy: "lightbulb"
        case .devices: AppObject.looking.glyph
        case .taildrop: "tray.and.arrow.down"
        case .disconnect: "bolt.horizontal.circle"
        case .update: AppObject.update.glyph
        }
    }
}
