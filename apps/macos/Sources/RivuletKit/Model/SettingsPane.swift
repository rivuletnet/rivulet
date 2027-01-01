import Foundation

/// The settings page's groups: the app's own preferences and this machine's installation.
/// Everything else sits with what it belongs to (an endpoint on its page, the
/// configuration's file and the control socket on the configuration page).
public enum SettingsPane: String, CaseIterable, Sendable {
    case general, notifications, devices, panel, service, about

    public var title: String {
        switch self {
        case .general: L("通用")
        case .notifications: L("通知")
        case .devices: L("设备")
        case .panel: L("面板")
        case .service: L("内核")
        case .about: L("关于")
        }
    }
}
