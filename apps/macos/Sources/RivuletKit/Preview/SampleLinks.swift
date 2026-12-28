import Foundation
import RivuletControl

/// The sample's paired devices: a phone connected and open to look at, one in its usual
/// state, and a tablet asleep.
extension SampleKernel {
    static func link(_ name: String, _ platform: LinkPlatform, _ state: LinkState, seen seconds: UInt64 = 0, follows: String? = nil,
                     letsLook: Bool = false, now: Date) -> LinkedDevice {
        let ms = UInt64(now.timeIntervalSince1970 * 1000)
        return LinkedDevice(
            follows: follows, id: "id-\(name)", lastSeenMs: ms - seconds * 1000, letsLook: letsLook, mayFollow: follows != nil, name: name, pairedAtMs: ms - 9 * 86_400_000, platform: platform, role: .guest, state: state, via: .lan)
    }

    public static func links(now: Date = Date()) -> LinkStatus {
        LinkStatus(devices: [
            link("iPhone", .ios, .connected, follows: "日常", letsLook: true, now: now),
            link("小米手机", .android, .idle, seen: 180, follows: "日常", now: now),
            link("阳台上的旧平板电脑", .android, .asleep, seen: 7200, follows: "测试", now: now),
        ], id: "id-this-mac", listener: LinkListener(port: 27843))
    }

    /// Every other way a device can stand.
    public static func awayLinks(now: Date = Date()) -> LinkStatus {
        LinkStatus(devices: [
            link("iPhone", .ios, .stopped, seen: 1500, follows: "日常", now: now),
            link("书房的电脑", .windows, .stopped, seen: 10_800, now: now),
            link("小米手机", .android, .lost, seen: 90_000, follows: "日常", now: now),
            link("旧手机", .android, .removed, seen: 6 * 86_400, now: now),
        ], id: "id-this-mac", listener: LinkListener(port: 27843))
    }

    /// A phone that just read the code.
    public static func newPhone(now: Date = Date()) -> LinkedDevice {
        var phone = link("新手机", .ios, .connected, now: now)
        phone.mayFollow = true
        return phone
    }

    /// The device looks at this one now, as `allow` lets it, or did a moment ago.
    public func showViewing(_ id: String, lately: Bool = false, now: Date = Date()) {
        let ms = UInt64(now.timeIntervalSince1970 * 1000) - (lately ? 90_000 : 0)
        guard let device = changeLink(id, { $0.access = LinkAccess(viewedAtMs: ms) }) else { return }
        let item = AttentionItem(
            payload: .deviceViewing(AttentionDeviceViewing(device: id, lookedMs: lately ? ms : nil, name: device.name)), buttons: [.openDevice], conclusionLevel: .passing,
            key: "device_viewing:\(id)", level: .notice, sinceMs: ms, text: "conclusion.device_viewing" + (lately ? "/lately" : ""), updatedMs: ms)
        respond(Methods.attentionList.name, with: (response(Methods.attentionList.name, as: [AttentionItem].self) ?? []).filter { $0.key != item.key } + [item])
        push(.attentionRaised(item))
    }

    public func stopViewing(_ id: String) {
        let key = "device_viewing:\(id)"
        let held = response(Methods.attentionList.name, as: [AttentionItem].self) ?? []
        guard let item = held.first(where: { $0.key == key }), case .deviceViewing(let viewing) = item.payload else { return }
        respond(Methods.attentionList.name, with: held.filter { $0.key != key })
        push(.attentionResolved(AttentionResolution(
            payload: .deviceViewing(viewing), ended: .notInUse, endedMs: UInt64(Date().timeIntervalSince1970 * 1000), key: key, sinceMs: item.sinceMs, text: item.text)))
    }

    /// The port paired devices dial is taken.
    public static let portTaken = LinkListener(
        problem: LinkProblem(code: .linkCannotListen, error: "cannot listen on port 27843", params: ["port": .number(27843)]))

    /// Changes the paired devices or the pairing, and says so as the kernel does.
    public func changeLinks(_ body: (inout LinkStatus) -> Void) {
        var status = response(Methods.linkStatus.name, as: LinkStatus.self) ?? LinkStatus(devices: [])
        body(&status)
        respond(Methods.linkStatus.name, with: status)
        push(.linkChanged(status))
    }

    /// The code last made ended, by a device that read it or without one.
    public func endPairing(_ state: LinkPairingState, by device: LinkedDevice? = nil) {
        changeLinks {
            $0.pairing?.state = state
            $0.pairing?.device = device?.id
            if let device { $0.devices.append(device) }
        }
    }

    /// Answers what changes the pairings; nil for any other method.
    func link<P>(_ method: String, _ params: P) throws -> (any Sendable)? {
        if changesProfiles, let answer = try profile(method, params) { return answer }
        if refusesLinks, params is LinkTarget { throw RpcError(code: ErrorCode.forbidden, message: "forbidden", reasonCode: .rpcForbidden) }
        switch params {
        case is LinkPair:
            let expires = UInt64(Date().timeIntervalSince1970 * 1000) + 300_000
            changeLinks { $0.pairing = LinkPairing(expiresMs: expires, state: .waiting) }
            // As long as a real one, with addresses of the documentation's ranges.
            let key = String(repeating: "b3JpAAAAAAA", count: 4).prefix(43)
            return LinkCode(
                code: "rivulet://pair?v=1&k=\(key)&s=c2FtcGxlLXNlY3JldC0xNg&p=27843&a=192.0.2.10,2001:db8::10,sample.local&n=Sample", expiresMs: expires)
        case let p as LinkRename:
            var renamed: LinkedDevice?
            changeLinks {
                guard let i = $0.devices.firstIndex(where: { $0.id == p.device }) else { return }
                $0.devices[i].name = p.name.isEmpty ? $0.devices[i].id.replacingOccurrences(of: "id-", with: "") : p.name
                renamed = $0.devices[i]
            }
            guard let renamed else { throw RpcError(code: ErrorCode.notFound, message: "no paired device '\(p.device)'") }
            return renamed
        case let p as LinkJoin: return try join(p)
        case let p as FollowStart: return startFollowing(p)
        case is ProfileName where method == Methods.followStop.name:
            stopFollowing()
            return Empty()
        case let p as LinkTarget where method == Methods.linkAllow.name:
            return changeLink(p.device) { $0.access = LinkAccess(viewedAtMs: $0.access?.viewedAtMs) }
        case let p as LinkTarget where method == Methods.linkDisallow.name:
            stopViewing(p.device)
            return changeLink(p.device) { $0.access = nil }
        case let p as LinkTarget where method == Methods.linkAllowFollow.name:
            return changeLink(p.device, as: .guest) { $0.mayFollow = true }
        case let p as LinkTarget where method == Methods.linkDisallowFollow.name:
            return changeLink(p.device, as: .guest) { $0.mayFollow = nil }
        case let p as LinkTarget where method == Methods.linkProfiles.name:
            guard let device = response(Methods.linkStatus.name, as: LinkStatus.self)?.devices.first(where: { $0.id == p.device }) else {
                throw RpcError(code: ErrorCode.notFound, message: "no paired device '\(p.device)'")
            }
            if device.state != .connected { throw Self.refusal(.linkHostUnreachable, ["device": .string(device.name)]) }
            guard lock.withLock({ letsFollow }) else { throw Self.refusal(.followNotAllowed, ["device": .string(device.name), "here": .string("Mac mini")]) }
            return hostProfiles()
        case let p as LinkTarget where method == Methods.linkRemove.name:
            changeLinks { $0.devices.removeAll { $0.id == p.device } }
            return Empty()
        default:
            if method == Methods.followUpdate.name {
                guard var status = response(Methods.followStatus.name, as: FollowStatus.self) else {
                    throw RpcError(code: ErrorCode.notFound, message: "this configuration follows none")
                }
                status.checkedAtMs = UInt64(Date().timeIntervalSince1970 * 1000)
                respond(Methods.followStatus.name, with: status)
                return status
            }
            if method == Methods.linkCancelPairing.name {
                changeLinks { $0.pairing = nil }
                return Empty()
            }
            return nil
        }
    }
}
