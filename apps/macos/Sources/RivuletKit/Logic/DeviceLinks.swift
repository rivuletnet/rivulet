import Foundation
import RivuletControl

/// Paired devices in words: how each stands, what follows a configuration here, and
/// whether one lets this computer look at it.
public enum DeviceLinks {
    public enum Tone: Sendable {
        case connected
        /// The usual state between two checks: nothing to point out.
        case idle
        case away
        /// It has to be paired again.
        case refused
    }

    public static func tone(_ state: LinkState) -> Tone {
        switch state {
        case .connected: .connected
        case .idle, .unknown: .idle
        case .asleep, .stopped, .lost: .away
        case .removed: .refused
        }
    }

    /// `已连接 · 局域网`, or when it last was and why it is away.
    public static func state(_ device: LinkedDevice, now: Date) -> String {
        if device.state == .connected {
            let path: String? = switch device.via {
            case .lan: TextTable.text(.word, "link_path.lan")
            case .tailnet: "Tailscale"
            case .unknown, nil: nil
            }
            return [L("已连接"), path].compactMap { $0 }.joined(separator: " · ")
        }
        var key = "link_state.\(device.state.rawValue)"
        // A computer has no VPN to turn off: its kernel stops.
        if device.state == .stopped, device.platform != .ios, device.platform != .android { key += "/computer" }
        return TextTable.text(.word, key, ["ago": Format.ago(device.lastSeenMs ?? device.pairedAtMs, now: now)])
    }

    public static func symbol(_ platform: LinkPlatform) -> String {
        switch platform {
        case .ios: "iphone"
        case .android: "smartphone"
        case .macos: "laptopcomputer"
        case .linux: "server.rack"
        case .windows, .unknown: "pc"
        }
    }

    /// `可以查看`: it lets this device look at it; nil when it does not.
    public static func access(_ device: LinkedDevice) -> String? {
        guard device.letsLook == true, device.state != .removed else { return nil }
        return TextTable.text(.message, "link_may_look")
    }

    /// The devices that look at this one now, by the kernel's items.
    public static func viewing(_ held: [AttentionItem]) -> Set<String> {
        Set(held.compactMap { if case .deviceViewing(let v) = $0.payload, v.lookedMs == nil { v.device } else { nil } })
    }

    /// The devices that follow the configuration `profile` of this computer.
    public static func followers(of profile: String?, in links: LinkStatus?) -> [LinkedDevice] {
        guard let profile, let links else { return [] }
        return links.devices.filter { $0.role == .guest && $0.follows == profile }
    }

    /// `iPhone 在跟随`, `iPhone、iPad 在跟随`, `3 台设备在跟随`; nil without any.
    public static func followed(by devices: [LinkedDevice]) -> String? {
        switch devices.count {
        case 0: nil
        case 1, 2: TextTable.text(.message, "link_followed", ["devices": devices.map(\.name).joined(separator: L("、"))])
        default: TextTable.text(.message, "link_followed/many", ["count": String(devices.count)])
        }
    }

    /// The command that looks at `device`, to paste into a terminal: by its name, or by its
    /// identifier when that would not name it alone or could be read as an option.
    public static func command(_ device: LinkedDevice, in links: LinkStatus?, program: String = "rivulet") -> String {
        let shared = (links?.devices ?? []).contains { $0.id != device.id && $0.name == device.name }
        let target = shared || device.name.hasPrefix("-") ? device.id : device.name
        // An identifier can begin with a dash too, which only the joined form takes.
        let option = target.hasPrefix("-") ? "--device=" : "--device "
        return "\(ReasonText.shellWord(program)) \(option)\(ReasonText.shellWord(target)) status"
    }
}

/// A paired device. Two computers can each follow the other: each way is paired on its own,
/// and `link.status` then has the device twice.
public struct LinkPeer: Identifiable, Equatable, Sendable {
    /// Never empty.
    private var ways: [LinkedDevice]

    /// As one that follows this computer.
    public var guest: LinkedDevice? { ways.first { $0.role == .guest } }
    /// As one this computer follows.
    public var host: LinkedDevice? { ways.first { $0.role == .host } }
    public var id: String { ways[0].id }

    /// The way that says most about how it stands now.
    public var device: LinkedDevice {
        ways.first { $0.state == .connected } ?? ways.dropFirst().reduce(ways[0]) { ($0.lastSeenMs ?? 0) < ($1.lastSeenMs ?? 0) ? $1 : $0 }
    }

    /// The devices of `status`, each once, in its order.
    public static func all(in status: LinkStatus) -> [LinkPeer] {
        status.devices.reduce(into: []) { peers, device in
            if let i = peers.firstIndex(where: { $0.id == device.id }) { peers[i].ways.append(device) }
            else { peers.append(LinkPeer(ways: [device])) }
        }
    }
}
