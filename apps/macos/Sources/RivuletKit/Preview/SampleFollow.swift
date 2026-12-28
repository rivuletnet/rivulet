import Foundation
import RivuletControl

/// The phone's side of the sample's paired devices: a Mac that a pairing code adds, whose
/// configurations can be followed. It answers while the sample kernel is stopped as well, as
/// the embedded one does.
extension SampleKernel: OfflineLinks {
    /// How the followed configuration stands.
    public enum FollowCase: String, CaseIterable, Sendable {
        case current, waiting, unreachable, refused, gone, unpaired
    }

    public static let hostID = "Zm9sbG93LXNhbXBsZS1tYWM"
    public static let hostName = "书房的 Mac"
    public static let hostProfile = "日常"
    /// The node and the subscription of the sample configuration that stand for ones added here.
    public static let addedNode = "us-naive"
    public static let addedSource = "airport"
    /// The sample's endpoint that stands for one added here; the others are the Mac's.
    public static let addedEndpoint = "wg"
    /// A node of the Mac's, whose name one added here has too when it is `refused`.
    public static let takenNode = "hk-naive"
    /// A code the sample Mac could show; one with `expired` in it is too old.
    public static let pairingCode = "rivulet://pair?v=1&k=c2FtcGxl&s=c2VjcmV0&p=9443&a=192.0.2.10&n=%E4%B9%A6%E6%88%BF%E7%9A%84%20Mac"

    static func host(_ state: LinkState = .connected, now: Date) -> LinkedDevice {
        let ms = UInt64(now.timeIntervalSince1970 * 1000)
        let away = state != .connected
        return LinkedDevice(
            id: hostID, lastSeenMs: away ? ms - 5 * 3_600_000 : ms, name: hostName, pairedAtMs: ms - 12 * 86_400_000, platform: .macos, role: .host,
            state: state, via: away ? nil : .lan)
    }

    /// Answers from now on as on a phone: with the Mac paired, or with nothing yet.
    public func showPhone(host state: LinkState? = nil, now: Date = Date()) {
        respond(Methods.linkStatus.name, with: LinkStatus(devices: state.map { [Self.host($0, now: now)] } ?? []))
        // 日常 is the Mac's.
        useProfile("默认", follows: nil, now: now)
    }

    /// As on a computer that follows the Mac in the study, which follows this one too: beside
    /// the devices of `links`, that Mac is there both ways.
    public func showComputer(_ shown: FollowCase = .current, now: Date = Date()) {
        var guest = Self.host(now: now)
        guest.role = .guest
        guest.follows = "默认"
        changeLinks {
            $0 = Self.links(now: now)
            $0.devices += [Self.host(shown == .unreachable ? .lost : shown == .unpaired ? .removed : .connected, now: now), guest]
        }
        showFollow(shown, now: now)
    }

    /// Two more computers: one let in, and one that lets this device look at it and is away.
    public func pairMore(now: Date = Date()) {
        changeLinks {
            var pc = Self.link("书房的电脑", .windows, .idle, seen: 600, now: now)
            pc.role = .host
            pc.access = LinkAccess(viewedAtMs: UInt64(now.timeIntervalSince1970 * 1000) - 86_400_000)
            var server = Self.link("家里的服务器", .linux, .lost, seen: 7200, letsLook: true, now: now)
            server.role = .host
            $0.devices += [pc, server]
        }
    }

    /// The Mac does not let this device follow.
    public func refuseFollowing() { lock.withLock { letsFollow = false } }

    /// The Mac may look at this phone, and has just done so.
    public func openToHost(now: Date = Date()) {
        let ms = UInt64(now.timeIntervalSince1970 * 1000)
        _ = changeLink(Self.hostID) { $0.access = LinkAccess(viewedAtMs: ms - 180_000) }
    }

    /// The configuration in use follows the Mac's.
    public func showFollow(_ shown: FollowCase, now: Date = Date()) {
        let ms = UInt64(now.timeIntervalSince1970 * 1000)
        func problem(_ code: ReasonCode, _ params: [String: JSONValue] = [:]) -> LinkProblem {
            LinkProblem(code: code, error: code.rawValue, params: params)
        }
        let device: [String: JSONValue] = ["device": .string(Self.hostName)]
        let read = ms - 3 * 3_600_000
        var s = FollowStatus(
            checkedAtMs: ms - 120_000, name: Self.hostProfile,
            source: FollowSource(device: Self.hostID, deviceName: Self.hostName, profile: Self.hostProfile), state: .current,
            version: FollowVersion(id: "a", modifiedAtMs: read, receivedAtMs: read + 4000))
        switch shown {
        case .current: break
        case .waiting:
            s.state = .waiting
            s.checkedAtMs = nil
            s.version = nil
            s.problem = problem(.followPending)
        case .unreachable:
            s.state = .unreachable
            s.checkedAtMs = ms - 5 * 3_600_000
            s.problem = problem(.linkHostUnreachable, device)
        case .refused:
            s.state = .refused
            s.problem = problem(.followFileMissing, ["path": .string("rules/work.json")])
            s.refused = FollowVersion(id: "b", modifiedAtMs: ms - 540_000, receivedAtMs: ms - 540_000)
            s.leftOut = [
                FollowLeftOut(cause: .nameTaken, kind: .node, name: Self.takenNode),
                FollowLeftOut(cause: .nameTaken, kind: .subscription, name: Self.addedSource),
                FollowLeftOut(cause: .groupGone, group: "work", kind: .node, name: Self.addedNode),
            ]
        case .gone:
            s.state = .gone
            s.problem = problem(.followProfileGone, ["profile": .string(Self.hostProfile)])
        case .unpaired:
            s.state = .unpaired
            s.problem = problem(.linkRemoved, device)
        }
        follow(s, now: now)
        push(.followChanged(s))
    }

    static func refusal(_ code: ReasonCode, _ params: [String: JSONValue] = [:]) -> RpcError {
        RpcError(code: code == .followNotAllowed ? ErrorCode.forbidden : ErrorCode.unreachable, message: code.rawValue, params: params, reasonCode: code)
    }

    @discardableResult
    public func changeLink(_ id: String, as role: LinkRole? = nil, _ body: (inout LinkedDevice) -> Void) -> LinkedDevice? {
        var changed: LinkedDevice?
        changeLinks {
            guard let i = $0.devices.firstIndex(where: { $0.id == id && $0.role == role ?? $0.role }) else { return }
            body(&$0.devices[i])
            changed = $0.devices[i]
        }
        return changed
    }

    func join(_ p: LinkJoin) throws -> LinkJoined {
        guard DeviceLinks.code(p.code) != nil else { throw Self.refusal(.linkCodeInvalid) }
        if p.code.contains("expired") { throw Self.refusal(.linkCodeExpired) }
        if p.code.contains("away") { throw Self.refusal(.linkHostUnreachable, ["device": .string(DeviceLinks.codeDevice(p.code) ?? Self.hostName)]) }
        var device = Self.host(now: Date())
        device.name = DeviceLinks.codeDevice(p.code) ?? device.name
        device.pairedAtMs = UInt64(Date().timeIntervalSince1970 * 1000)
        changeLinks { status in
            status.devices.removeAll { $0.id == device.id }
            status.devices.append(device)
        }
        // Paired for its own sake, a device is not let follow.
        lock.withLock { letsFollow = p.follow }
        return LinkJoined(device: device, profiles: p.follow ? hostProfiles() : [])
    }

    func hostProfiles() -> [LinkProfile] {
        let ms = UInt64(Date().timeIntervalSince1970 * 1000)
        let follow = response(Methods.followStatus.name, as: FollowStatus.self)
        return [
            LinkProfile(current: true, followedBy: follow.flatMap { $0.source.profile == Self.hostProfile ? $0.name : nil }, modifiedAtMs: ms - 3 * 3_600_000, name: Self.hostProfile),
            LinkProfile(current: false, followedBy: follow.flatMap { $0.source.profile == "出差" ? $0.name : nil }, modifiedAtMs: ms - 6 * 86_400_000, name: "出差"),
        ]
    }

    func startFollowing(_ p: FollowStart) -> FollowStatus {
        let now = Date()
        let ms = UInt64(now.timeIntervalSince1970 * 1000)
        let device = response(Methods.linkStatus.name, as: LinkStatus.self)?.devices.first { $0.id == p.device }
        let status = FollowStatus(
            checkedAtMs: ms, name: p.name ?? p.profile, source: FollowSource(device: p.device, deviceName: device?.name, profile: p.profile), state: .current,
            version: FollowVersion(id: "a", modifiedAtMs: ms - 3 * 3_600_000, receivedAtMs: ms))
        follow(status, now: now)
        push(.followChanged(status))
        push(.configApplied(ConfigChange(generation: 52)))
        return status
    }

    func stopFollowing() {
        guard let status = response(Methods.followStatus.name, as: FollowStatus.self) else { return }
        respond(Methods.followStatus.name, with: nil)
        useProfile(status.name, follows: nil, now: Date())
        guard var view = response(Methods.configGet.name, as: ConfigView.self) else { return }
        view.file.config = view.config
        respond(Methods.configGet.name, with: view)
    }

    /// The configuration in use follows: its file has only what was added here.
    private func follow(_ status: FollowStatus, now: Date) {
        respond(Methods.followStatus.name, with: status)
        useProfile(status.name, follows: status.source, now: now)
        guard var view = response(Methods.configGet.name, as: ConfigView.self) else { return }
        let left = status.leftOut ?? []
        func entry(_ name: String, _ list: [JSONValue], at key: String, _ own: String) -> JSONValue? {
            guard var o = list.first(where: { Profile.name($0) == name })?.objectValue else { return nil }
            // Of the same name, and another: the one in effect is the Mac's.
            if left.contains(where: { $0.name == name && $0.cause == .nameTaken }) { o[key] = .string(own) }
            return .object(o)
        }
        let nodes = [Self.addedNode] + left.filter { $0.kind == .node && $0.cause == .nameTaken }.map(\.name)
        let gone = left.filter { $0.cause == .groupGone }.compactMap { l in
            l.group.map { JSONValue.object(["name": .string($0), "members": .array([.string(l.name)])]) }
        }
        if view.file.config["follow"] == nil {
            let rules = Profile.rules(view.file.config)
            lock.withLock { followedRules = rules }
        }
        view.file.config = .object([
            "follow": .object(["device": .string(status.source.device), "profile": .string(status.source.profile)]),
            "nodes": .array(nodes.compactMap { entry($0, Profile.nodes(view.config), at: "server", "mine.example.net") }),
            "endpoints": .array([entry(Self.addedEndpoint, Profile.endpoints(view.config), at: "", "")].compactMap { $0 }),
            "subscriptions": .array([entry(Self.addedSource, view.config["subscriptions"]?.arrayValue ?? [], at: "url", "https://mine.example.net/sub")].compactMap { $0 }),
            "groups": .array([.object(["name": .string("proxy"), "members": .array([.string(Self.addedNode)])])] + gone),
        ])
        view.file.profile = status.name
        respond(Methods.configGet.name, with: view)
    }

    private func useProfile(_ name: String, follows source: FollowSource?, now: Date) {
        let ms = UInt64(now.timeIntervalSince1970 * 1000)
        let others = (response(Methods.profileList.name, as: [ProfileInfo].self) ?? []).filter { $0.name != name && $0.name != Self.hostProfile }
        respond(Methods.profileList.name, with: [ProfileInfo(current: true, follows: source, modifiedAtMs: ms, name: name)] + others.map {
            var p = $0
            p.current = false
            return p
        })
        if var view = response(Methods.configGet.name, as: ConfigView.self) {
            view.file.profile = name
            respond(Methods.configGet.name, with: view)
        }
        ownVersions(name)
        guard var info = response(Methods.daemonInfo.name, as: DaemonInfo.self) else { return }
        info.profile?.name = name
        respond(Methods.daemonInfo.name, with: info)
    }

    // MARK: While it does not run

    public func profileNames() -> [String] {
        (response(Methods.profileList.name, as: [ProfileInfo].self) ?? []).map(\.name)
    }

    public func answer(_ method: String, _ params: String) throws -> String {
        struct Reply<R: Encodable>: Encodable {
            var result: R?
            var error: RpcError?

            enum CodingKeys: CodingKey { case result, error }

            /// As the kernel in the app does: nothing is null, not left out.
            func encode(to encoder: any Encoder) throws {
                var answer = encoder.container(keyedBy: CodingKeys.self)
                if let error { return try answer.encode(error, forKey: .error) }
                try answer.encode(result, forKey: .result)
            }
        }
        func reply<P: Codable, R: Codable>(_ m: RPCMethod<P, R>) throws -> String {
            var out = Reply<R>()
            do {
                let p = try JSONDecoder().decode(P.self, from: Data(params.utf8))
                if let gone = lock.withLock({ gone(p) }) { throw gone }
                let named = Self.profile(p).map { "\(m.name)@\($0)" }
                if let selection = p as? Selection {
                    select(selection)
                    record(m.name, params)
                    out.result = Empty() as? R
                } else if let p = p as? Rollback, let name = p.profile {
                    record(m.name, params)
                    out.result = try goBack(name, to: p.generation, by: p.actor) as? R
                } else if let answer = try link(m.name, p), let value = answer as? R {
                    if m.name == Methods.profileCreate.name { record(m.name, params) }
                    out.result = value
                } else if let named, let q = p as? ConfigQuery, let view = response(named, as: ConfigView.self) {
                    record(m.name, params)
                    out.result = Self.page(view, q) as? R
                } else if let named, let value = response(named, as: R.self) {
                    record(m.name, params)
                    out.result = value
                } else if let q = p as? ConfigQuery, let view = response(m.name, as: ConfigView.self) {
                    out.result = Self.page(view, q) as? R
                } else {
                    record(m.name, params)
                    out.result = response(m.name, as: R.self)
                }
            } catch let e as RpcError { out.error = e }
            return String(decoding: try JSONEncoder().encode(out), as: UTF8.self)
        }
        return switch method {
        case Methods.linkStatus.name: try reply(Methods.linkStatus)
        case Methods.linkJoin.name: try reply(Methods.linkJoin)
        case Methods.linkRename.name: try reply(Methods.linkRename)
        case Methods.linkRemove.name: try reply(Methods.linkRemove)
        case Methods.linkAllow.name: try reply(Methods.linkAllow)
        case Methods.linkDisallow.name: try reply(Methods.linkDisallow)
        case Methods.linkProfiles.name: try reply(Methods.linkProfiles)
        case Methods.followStart.name: try reply(Methods.followStart)
        case Methods.followStatus.name: try reply(Methods.followStatus)
        case Methods.configSchema.name: try reply(Methods.configSchema)
        case Methods.configGet.name: try reply(Methods.configGet)
        case Methods.configWrite.name: try reply(Methods.configWrite)
        case Methods.configPlan.name: try reply(Methods.configPlan)
        case Methods.configTakeover.name: try reply(Methods.configTakeover)
        case Methods.configHistory.name: try reply(Methods.configHistory)
        case Methods.configRollback.name: try reply(Methods.configRollback)
        case Methods.managedStatus.name: try reply(Methods.managedStatus)
        case Methods.managedUpdate.name: try reply(Methods.managedUpdate)
        case Methods.profileList.name: try reply(Methods.profileList)
        case Methods.profileCreate.name: try reply(Methods.profileCreate)
        case Methods.profileSwitch.name: try reply(Methods.profileSwitch)
        case Methods.profileRename.name: try reply(Methods.profileRename)
        case Methods.profileDelete.name: try reply(Methods.profileDelete)
        case Methods.deviceGet.name: try reply(Methods.deviceGet)
        case Methods.deviceSet.name: try reply(Methods.deviceSet)
        case Methods.stateGet.name: try reply(Methods.stateGet)
        case Methods.selectorSelect.name: try reply(Methods.selectorSelect)
        case Methods.subscriptionList.name: try reply(Methods.subscriptionList)
        case Methods.subscriptionUpdate.name: try reply(Methods.subscriptionUpdate)
        default: throw RpcError(code: ErrorCode.unsupported, message: "sample kernel has no \(method)")
        }
    }
}
