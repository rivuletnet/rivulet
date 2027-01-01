import Foundation
import RivuletControl

/// Networks by the names people see: the name the user gave or the Wi-Fi name as the kernel
/// gives it, else the kind and gateway in Chinese.
public enum NetworkNames {
    /// `家里`, `home-5g`, `Wi-Fi · 192.168.1.1`, `有线 · 192.168.1.1`, `蜂窝`; another kind of
    /// interface by the kernel's name (its interface).
    public static func label(_ n: NetworkIdentity) -> String {
        switch n.nameSource {
        case .user, .wifi: return n.name
        case .derived, .unknown: break
        }
        let kind = type(n.kind.rawValue)
        switch n.kind {
        case .wifi, .wired: break
        case .cellular: return kind
        case .other, .unknown: return n.name
        }
        return n.gateway.map { "\(kind) · \($0)" } ?? kind
    }

    /// The kinds of network a rule can name (`network_type`), as the configuration writes them.
    public static let types = ["wifi", "wired", "cellular", "other"]

    /// A kind by its name: `Wi-Fi`, `有线`, `蜂窝`, `其他`.
    public static func type(_ key: String) -> String {
        ["wifi": "Wi-Fi", "wired": L("有线"), "cellular": L("蜂窝"), "other": L("其他")][key] ?? key
    }

    /// The name the user gave, to edit.
    public static func userName(_ n: NetworkIdentity) -> String? {
        n.nameSource == .user ? n.name : nil
    }

    /// What the network is called without the user's name: its Wi-Fi name or the derived one.
    public static func fallback(_ n: NetworkIdentity) -> String {
        if let wifi = n.wifiName { return wifi }
        var plain = n
        plain.nameSource = .derived
        return label(plain)
    }

    /// The menu item that drops the user's name, saying what the network goes back to;
    /// nil without one.
    public static func restoreTitle(_ n: NetworkIdentity) -> String? {
        userName(n) == nil ? nil : L("恢复为「%@」", fallback(n))
    }
}

/// Whether the app may still ask to read Wi-Fi names, and how. Only macOS sets it: the user
/// asks with 显示 Wi-Fi 名称 in a network's menu; once they answered, the item is gone.
@MainActor @Observable
public final class WifiNameAccess {
    /// The question was not asked yet.
    public var canAsk = false
    /// Asks the system for location permission (when in use).
    @ObservationIgnored public var ask: @MainActor () -> Void = {}

    public init() {}
}
