import Foundation
import RivuletControl

extension LinkProblem {
    public var text: String { ReasonText.text(code, params, message: error) }
    var obstacle: Obstacle { Obstacle(code, params ?? [:], message: error) }
}

/// What a device that pairs with a computer and follows its configurations says.
extension DeviceLinks {
    private static let codeStart = "rivulet://pair?"

    /// The pairing code in `text`, as pasted, scanned or opened; nil when it is something else.
    public static func code(_ text: String) -> String? {
        let s = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard s.lowercased().hasPrefix(codeStart), !s.contains(where: \.isWhitespace) else { return nil }
        return s
    }

    /// Whether typing on from `text` can make a pairing code; true for nothing typed.
    static func beginsCode(_ text: String) -> Bool {
        codeStart.hasPrefix(text.trimmingCharacters(in: .whitespacesAndNewlines).lowercased())
    }

    /// The name of the device that shows `code` (`n`, percent-encoded).
    public static func codeDevice(_ code: String) -> String? {
        guard let query = code.split(separator: "?", maxSplits: 1).dropFirst().first,
              let name = query.split(separator: "&").first(where: { $0.hasPrefix("n=") })?.dropFirst(2).removingPercentEncoding,
              !name.trimmingCharacters(in: .whitespaces).isEmpty
        else { return nil }
        return name
    }

    /// Where the device that shows `code` listens: its first address on the local network
    /// (`a`) and its port (`p`).
    public static func codeAddress(_ code: String) -> (host: String, port: UInt16)? {
        guard let query = code.split(separator: "?", maxSplits: 1).dropFirst().first else { return nil }
        func value(_ key: String) -> Substring? { query.split(separator: "&").first { $0.hasPrefix(key + "=") }?.dropFirst(key.count + 1) }
        guard let host = value("a")?.split(separator: ",").first.flatMap({ String($0).removingPercentEncoding }), !host.isEmpty else { return nil }
        return (host, value("p").flatMap { UInt16($0) } ?? 27843)
    }

    /// What a text that is no pairing code is.
    static var notACode: String { ReasonText.text(.linkCodeInvalid, nil, message: "") }

    /// Under a device in the list: how it stands, or that it removed this one, as it will not
    /// come back.
    public static func caption(_ d: LinkedDevice, now: Date) -> String {
        tone(d.state) == .refused ? problem(d)?.text ?? "" : state(d, now: now)
    }

    /// Why a device cannot be reached; nil while it can, or when nothing is wrong.
    public static func problem(_ d: LinkedDevice) -> Obstacle? {
        let code: ReasonCode
        switch d.state {
        case .asleep: code = .linkDeviceAsleep
        case .stopped: code = .linkDeviceStopped
        // A computer that removed this device while it was away looks the same from here.
        case .lost: code = d.role == .host ? .linkHostUnreachable : .linkDeviceLost
        case .removed: code = .linkRemoved
        default: return nil
        }
        return Obstacle(
            code, ["device": .string(d.name), "platform": .string(d.platform.rawValue), "role": .string(d.role.rawValue)], message: code.rawValue)
    }

    /// Why the newest version is not in use; nil while it is.
    public static func problem(_ f: FollowStatus) -> Obstacle? {
        if f.state == .current { return nil }
        if let p = f.problem { return p.obstacle }
        return switch f.state {
        case .waiting: Obstacle(TextTable.text(.reason, "follow.pending"))
        case .unreachable: Obstacle(TextTable.text(.reason, "rpc.unreachable"))
        default: nil
        }
    }

    /// Whether the version in use may go on without anybody doing anything: up to date, or
    /// the other device is only away.
    public static func quiet(_ state: FollowState) -> Bool { state == .current || state == .unreachable }

    /// `书房的 Mac · 日常`, the configuration there only when it is called something else here.
    public static func source(_ s: FollowSource, as name: String) -> String {
        [s.deviceName, s.profile != name || s.deviceName == nil ? s.profile : nil].compactMap { $0 }.joined(separator: " · ")
    }

    /// What kind of thing was added here.
    public static func kind(_ kind: FollowAdded) -> String {
        switch kind {
        case .node: TextTable.text(.objectKind, "node")
        case .endpoint: TextTable.text(.objectKind, "endpoint")
        case .subscription: L("节点来源")
        case .unknown(let kind): kind
        }
    }

    /// Why something added here is not in effect.
    public static func leftOut(_ l: FollowLeftOut) -> String {
        TextTable.text(.word, "left_out.\(l.cause.rawValue)", l.group.map { ["group": $0] } ?? [:])
    }

    /// Set while a device may look at this one.
    public static func open(_ d: LinkedDevice) -> LinkAccess? { d.state == .removed ? nil : d.access }

    /// `正在查看这台设备`, over who does, from the kernel's item; nil for any other.
    static func notice(_ item: AttentionItem) -> Attention? {
        guard case .deviceViewing(let viewing) = item.payload else { return nil }
        return Attention(
            id: item.key, tone: .waiting, text: TextTable.text(.message, viewing.lookedMs == nil ? "link_viewing_here" : "link_viewing_here/lately"),
            detail: TextTable.text(.message, "link_viewing_by", ["name": viewing.name, "viewer": viewing.viewer ?? ""]), actions: [.stopAccess(viewing.device)])
    }
}
