import Foundation
import RivuletControl

/// What the menu bar item shows: the icon only, the icon and the speed, or the speed only.
public enum MenuBarDisplay: String, CaseIterable, Sendable {
    case icon, iconAndSpeed, speed

    public var title: String {
        switch self {
        case .icon: L("只显示图标")
        case .iconAndSpeed: L("图标和网速")
        case .speed: L("只显示网速")
        }
    }

    public var showsIcon: Bool { self != .speed }
    public var showsSpeed: Bool { self != .icon }
}

/// The state the menu bar item shows, apart from how it is drawn: dimmed while the kernel
/// is not connected, a badge when something needs the user, and a small mark in the
/// global and direct modes, so nobody stays in one by accident.
public struct MenuBarLook: Equatable, Sendable {
    public enum Mark: Equatable, Sendable {
        case none, global, direct
    }

    public var connected: Bool
    public var attention: Bool
    public var mark: Mark

    public init(connected: Bool, attention: Bool, mark: Mark) {
        self.connected = connected
        self.attention = attention
        self.mark = mark
    }

    /// `failed`: the kernel should run but does not answer, or its configuration does not
    /// start. A Tailscale endpoint waiting for a login or an approval needs the user too.
    /// A kernel stopped on purpose is only dimmed.
    public static func of(connected: Bool, failed: Bool, mode: String?, tailscale: [TailscaleState]) -> MenuBarLook {
        let waiting = tailscale.contains { $0 == .needsLogin || $0 == .needsApproval }
        let mark: Mark =
            switch connected ? mode : nil {
            case "global"?: .global
            case "direct"?: .direct
            default: .none
            }
        return MenuBarLook(connected: connected, attention: failed || (connected && waiting), mark: mark)
    }

    /// For VoiceOver: what the icon says beyond its name.
    public var spoken: String {
        var parts = [connected ? L("已连接") : TextTable.text(.word, "io_kind.not connected")]
        switch mark {
        case .global: parts.append(L("全局模式"))
        case .direct: parts.append(L("直连模式"))
        case .none: break
        }
        if attention { parts.append(L("需要处理")) }
        return parts.joined(separator: L("，"))
    }
}

/// The speed's two lines, narrow, in decimal bytes as every rate is: whole kilobytes below
/// 1 MB/s (`0KB/s`, `259KB/s`), then three significant figures (`2.64MB/s`, `12.3MB/s`,
/// `123MB/s`, `1.23GB/s`), so the widest value has three digits and the column stays
/// narrow. Upload on top, download below; the row says which, so there are no arrows.
public enum MenuBarSpeed {
    public static func format(_ bytesPerSecond: Double) -> String {
        let v = bytesPerSecond.isFinite ? max(bytesPerSecond, 0) : 0
        if v < 999_500 { return "\(Int((v / 1000).rounded()))" + Format.rateUnits[1] }
        let mb = v / 1_000_000
        if mb < 999.5 { return threeFigures(mb) + Format.rateUnits[2] }
        return threeFigures(v / 1_000_000_000) + Format.rateUnits[3]
    }

    /// `2.64`, `12.3`, `123`.
    static func threeFigures(_ x: Double) -> String {
        if x < 9.995 { return String(format: "%.2f", locale: RivuletLanguage.current.locale, x) }
        if x < 99.95 { return String(format: "%.1f", locale: RivuletLanguage.current.locale, x) }
        return String(format: "%.0f", locale: RivuletLanguage.current.locale, x)
    }

    /// The values the column is made wide enough for, so it never clips or changes width.
    public static let widest = [999_000.0, 9.99e6, 99.9e6, 999e6, 99.9e9].map(format)

    /// `(2.64MB/s, 259KB/s)`.
    public static func lines(down: Double, up: Double) -> (down: String, up: String) {
        (format(down), format(up))
    }
}
