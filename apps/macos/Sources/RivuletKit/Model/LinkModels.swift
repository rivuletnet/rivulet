import Foundation
import Observation
import RivuletControl

/// What the embedded kernel and the files answer while the kernel does not run; tests and
/// the sample stand in for it. All of it blocks.
public protocol OfflineLinks: Sendable {
    /// The JSON-RPC answer to a request about paired devices, the configuration or this
    /// device's settings (`offline_request`); up to 30 s.
    func answer(_ method: String, _ params: String) throws -> String
    /// The configurations there are.
    func profileNames() throws -> [String]
}

/// Requests about paired devices, following, the configuration and this device's settings: to
/// the running kernel, or to the embedded one's own answerer while it does not run, so that a
/// phone without a configuration can pair and get its first one, and one with a configuration
/// can change it.
@MainActor
public final class LinkCalls {
    public let store: KernelStore
    private let offline: any OfflineLinks
    private let running: @MainActor () -> Bool?

    /// `running`: whether a kernel runs in another process, or is starting or stopping
    /// there; nil until that is known. The embedded one cannot tell, and the two would write
    /// over each other's devices.
    public init(store: KernelStore, offline: any OfflineLinks, running: @escaping @MainActor () -> Bool?) {
        self.store = store
        self.offline = offline
        self.running = running
    }

    public var online: Bool { store.status.isOpen && running() == true }
    /// No kernel runs, nor is one starting.
    public var isStopped: Bool { running() == false }

    /// Whether to ask the running kernel, once that is settled: one that is starting is
    /// waited for. When it does not come the connection says why.
    private func asksKernel() async throws -> Bool {
        let deadline = ContinuousClock.now + .seconds(10)
        while !online, ContinuousClock.now < deadline {
            if running() == false { return false }
            try await Task.sleep(for: .milliseconds(100))
        }
        return true
    }

    func call<P: Encodable & Sendable, R: Decodable & Sendable>(_ method: RPCMethod<P, R>, _ params: P) async throws -> R {
        // The other device may have to be dialled first.
        if try await asksKernel() { return try await store.connection.call(method, params, timeout: .seconds(40)) }
        let offline = offline
        let name = method.name
        return try await Task.detached {
            let answer = try offline.answer(name, String(decoding: JSONEncoder().encode(params), as: UTF8.self))
            return try JSONDecoder().decode(Answer<R>.self, from: Data(answer.utf8)).result
        }.value
    }

    /// The configuration as the next start uses it, or the running kernel's.
    func configView() async throws -> ConfigView {
        try await ConfigView { try await self.call(Methods.configGet, ConfigQuery(offset: $0)) }
    }

    /// A result may be null, which is an answer too: `managed.status` of a configuration
    /// without a provider. An error is thrown.
    private struct Answer<R: Decodable>: Decodable {
        let result: R

        private enum CodingKeys: CodingKey { case result, error }

        init(from decoder: any Decoder) throws {
            let answer = try decoder.container(keyedBy: CodingKeys.self)
            if let error = try answer.decodeIfPresent(RpcError.self, forKey: .error) { throw error }
            result = try answer.decode(R.self, forKey: .result)
        }
    }

    /// Follows the configuration `profile` of `device` as a new one here, called as it is
    /// there unless that is taken, and uses it from then on, as importing one does. Returns
    /// its name here.
    func follow(_ device: LinkedDevice, _ profile: String) async throws -> String {
        let taken: Set<String>
        if try await asksKernel() {
            taken = Set(try await store.connection.call(Methods.profileList).map(\.name))
        } else {
            let offline = offline
            taken = Set(try await Task.detached { try offline.profileNames() }.value)
        }
        // 默认 is this device's own.
        let name = ImportPlan.profileName(profile, taken: taken, fallback: device.name)
        let status = try await call(
            Methods.followStart, FollowStart(device: device.id, name: name == profile ? nil : name, profile: profile, select: true))
        return status.name
    }
}

/// Pairing with the device that shows a code: the code scanned or pasted, what this device is
/// called there, and to follow a configuration of it, which ones it has.
@MainActor @Observable
public final class JoinModel: Identifiable {
    /// The pairing code, or what was typed so far.
    public private(set) var code = ""
    /// What the other device calls this one.
    public var name: String
    public private(set) var busy = false
    public private(set) var error: Obstacle?
    /// The camera shows on the page.
    public private(set) var scanning = false
    /// The camera permission was refused: the code can still be pasted.
    public private(set) var cameraRefused = false
    /// Pairing failed, and the system does not let the app reach the local network.
    public private(set) var localNetworkDenied = false
    public private(set) var joined: LinkJoined?
    /// The configuration being fetched to follow.
    public private(set) var following: String?
    /// The configuration followed, by its name here.
    public private(set) var followed: String?

    /// The device was paired before, and only a configuration of it is to be chosen.
    public let paired: LinkedDevice?
    /// Pairing is for following a configuration, and goes on to choosing one.
    public let follows: Bool

    @ObservationIgnored private let calls: LinkCalls
    @ObservationIgnored private let networkDenied: @MainActor (String) async -> Bool

    public init(calls: LinkCalls, paired device: LinkedDevice) {
        self.calls = calls
        paired = device
        follows = true
        networkDenied = { _ in false }
        name = ""
        list()
    }

    /// `follows`: whether a configuration is to be chosen next, which is what lets this device
    /// follow without being allowed to there.
    /// `networkDenied`: whether the system keeps the app from the device that shows a code,
    /// asked while this app and not the running kernel connects to it.
    public init(
        calls: LinkCalls, deviceName: String, code: String = "", follows: Bool, networkDenied: @escaping @MainActor (String) async -> Bool = { _ in false }
    ) {
        self.calls = calls
        self.networkDenied = networkDenied
        paired = nil
        self.follows = follows
        name = deviceName
        edit(code)
    }

    public var validCode: String? { DeviceLinks.code(code) }
    public var ready: Bool { !busy && validCode != nil && !name.trimmingCharacters(in: .whitespaces).isEmpty }

    public func edit(_ text: String) {
        guard !busy, text != code else { return }
        code = text
        localNetworkDenied = false
        error = validCode != nil || DeviceLinks.beginsCode(text) ? nil : Obstacle(DeviceLinks.notACode)
    }

    /// The camera may be used, or not.
    public func camera(_ granted: Bool) {
        cameraRefused = !granted
        scanning = granted
        if granted { error = nil }
    }

    public func stopScanning() { scanning = false }

    /// The camera did not open, or another app took it.
    public func cameraFailed() {
        scanning = false
        error = Obstacle(L("相机打不开"))
    }

    /// A code the camera read; anything but a pairing code is said and the camera goes on.
    public func scanned(_ text: String) {
        guard scanning else { return }
        guard let found = DeviceLinks.code(text) else {
            error = Obstacle(DeviceLinks.notACode)
            return
        }
        scanning = false
        error = nil
        edit(found)
    }

    public func pair() {
        guard ready, let code = validCode else { return }
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        run { [calls, networkDenied] in
            // Without the local network the other device may still be reached through Tailscale.
            let denied = calls.online ? false : await networkDenied(code)
            do {
                self.joined = try await calls.call(Methods.linkJoin, LinkJoin(code: code, follow: self.follows, name: name))
            } catch {
                self.localNetworkDenied = denied
                throw error
            }
        }
    }

    /// Asks the device that was paired before what it has.
    public func list() {
        guard let paired, !busy else { return }
        run { [calls] in
            self.joined = LinkJoined(device: paired, profiles: try await calls.call(Methods.linkProfiles, LinkTarget(device: paired.id)))
        }
    }

    public func follow(_ profile: LinkProfile) {
        guard let device = joined?.device, !busy, profile.followedBy == nil else { return }
        following = profile.name
        run { [calls] in
            defer { self.following = nil }
            self.followed = try await calls.follow(device, profile.name)
        }
    }

    private func run(_ body: @escaping @MainActor () async throws -> Void) {
        busy = true
        localNetworkDenied = false
        error = nil
        Task {
            do { try await body() } catch { self.error = Obstacle(error) }
            busy = false
        }
    }
}

/// The paired devices' pages: the devices, a device's configurations, and what can be changed.
@MainActor @Observable
public final class DevicesModel {
    @ObservationIgnored public let calls: LinkCalls
    /// As read while the kernel does not run.
    private var kept: LinkStatus?
    /// The configurations of the device shown, by its identifier.
    private var listed: (device: String, profiles: [LinkProfile])?
    /// Why the configurations of the device shown cannot be listed.
    public private(set) var profilesError: Obstacle?
    /// The configuration being fetched to follow.
    public private(set) var following: String?
    public private(set) var busy = false
    /// Why the last change was not made.
    public private(set) var error: Obstacle?

    /// What a device may do with this one: look at it, or follow its configurations.
    public enum Permission: Hashable, Sendable {
        case look, follow

        public var title: String { TextTable.text(.message, self == .look ? "link_lets_look" : "link_allow_follow") }
    }

    private struct Switch: Hashable {
        let permission: Permission
        let device: String
    }

    /// What was switched last, until the kernel has it.
    private var switched: [Switch: Bool] = [:]
    @ObservationIgnored private var switching: [Switch: Task<Void, Never>] = [:]
    /// The switch that did not take, and why.
    private var refused: (at: Switch, why: Obstacle)?

    public init(calls: LinkCalls) { self.calls = calls }

    public var online: Bool { calls.online }

    /// Nil until read.
    public var devices: [LinkedDevice]? { (online ? calls.store.links : kept)?.devices }

    public func device(_ id: String) -> LinkedDevice? { devices?.first { $0.id == id } }

    /// Whether `device` may: as just switched, before the kernel has it.
    public func allows(_ permission: Permission, _ device: LinkedDevice) -> Bool {
        guard device.state != .removed else { return false }
        return switched[Switch(permission: permission, device: device.id)] ?? (permission == .look ? device.access != nil : device.mayFollow == true)
    }

    /// What `device` may do here, for its row: also change things once a command let it. Switched
    /// on here it only looks.
    public func allowance(_ device: LinkedDevice) -> String? {
        guard allows(.look, device) else { return nil }
        let manages = device.access?.manage == true && switched[Switch(permission: .look, device: device.id)] == nil
        return TextTable.text(.message, manages ? "link_lets_manage" : "link_lets_look")
    }

    /// Why the switch did not take; nil once it is tried again.
    public func refusal(_ permission: Permission, _ id: String) -> Obstacle? {
        refused.flatMap { $0.at == Switch(permission: permission, device: id) ? $0.why : nil }
    }

    /// The last switch of any device that did not take.
    public var refusal: Obstacle? { refused?.why }

    /// Switches at once; when the kernel does not take it, the switch goes back and says why.
    /// Done once it has settled.
    @discardableResult
    public func allow(_ permission: Permission, _ id: String, _ on: Bool) -> Task<Void, Never> {
        let key = Switch(permission: permission, device: id)
        refused = nil
        error = nil
        switched[key] = on
        // The last one counts: what is under way goes on to it.
        if let underway = switching[key] { return underway }
        let task = Task {
            while let on = switched[key] {
                do {
                    let method = switch permission {
                    case .look: on ? Methods.linkAllow : Methods.linkDisallow
                    case .follow: on ? Methods.linkAllowFollow : Methods.linkDisallowFollow
                    }
                    _ = try await calls.call(method, LinkTarget(device: id))
                } catch {
                    refused = (key, Obstacle(error, doing: on ? L("打开失败") : L("关闭失败")))
                    switched[key] = nil
                }
                await load()
                if switched[key] == on { switched[key] = nil }
            }
            switching[key] = nil
        }
        switching[key] = task
        return task
    }

    public func profiles(of id: String) -> [LinkProfile]? { listed?.device == id ? listed?.profiles : nil }

    /// `本机允许接入` while a device may look at this one, else how many are paired.
    public func summary(now: Date) -> String? {
        guard let devices, !devices.isEmpty else { return nil }
        if devices.contains(where: { allows(.look, $0) }) { return TextTable.text(.message, "link_open") }
        return String(devices.count)
    }

    public func load() async {
        if online { return await calls.store.loadLinks() }
        if let status = try? await calls.call(Methods.linkStatus, Empty()) { kept = status }
    }

    public func loadProfiles(of id: String) async {
        if listed?.device != id { listed = nil }
        profilesError = nil
        do {
            let list = try await calls.call(Methods.linkProfiles, LinkTarget(device: id))
            guard !Task.isCancelled else { return }
            listed = (id, list)
        } catch {
            guard !Task.isCancelled else { return }
            profilesError = Obstacle(error)
        }
    }

    /// An empty name goes back to the one the device gives itself.
    public func rename(_ id: String, _ name: String) {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        run(L("改名失败")) { [calls] in _ = try await calls.call(Methods.linkRename, LinkRename(device: id, name: name)) }
    }

    public func remove(_ id: String) {
        run(L("移除失败")) { [calls] in _ = try await calls.call(Methods.linkRemove, LinkTarget(device: id)) }
    }

    /// Follows a configuration of `device`; `done` gets its name here.
    public func follow(_ device: LinkedDevice, _ profile: LinkProfile, done: @escaping @MainActor (String) -> Void) {
        guard !busy, profile.followedBy == nil else { return }
        following = profile.name
        run(L("跟随失败")) { [calls] in
            defer { self.following = nil }
            done(try await calls.follow(device, profile.name))
            await self.loadProfiles(of: device.id)
        }
    }

    private func run(_ failure: String, _ body: @escaping @MainActor () async throws -> Void) {
        guard !busy else { return }
        busy = true
        error = nil
        refused = nil
        Task {
            do { try await body() } catch { self.error = Obstacle(error, doing: failure) }
            await load()
            busy = false
        }
    }
}
