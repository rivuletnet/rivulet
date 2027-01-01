import Foundation
import Observation
import RivuletControl

/// What seals and opens configurations and finds devices nearby: the kernel's library in the
/// phone's app, its program beside the Mac's.
public protocol ShareBackend: Sendable {
    /// Takes a moment.
    func seal(_ given: ShareOpened) async throws -> ShareSealed
    /// Takes a moment; throws a ``ShareUnopened``.
    func open(_ text: String, passphrase: String) async throws -> ShareOpened
    /// Starts as the device `name`, doing nothing yet; nil when it cannot.
    func nearby(as name: String) -> (any NearbyLink)?
}

/// One stay on the local network.
public protocol NearbyLink: Sendable {
    /// Ends when the link breaks by itself.
    var events: AsyncStream<NearbyEvent> { get }
    func tell(_ command: NearbyCommand)
    func end()
}

/// Giving configurations to devices nearby and taking theirs. Others see this device only while a
/// page that takes a configuration in is open (``receive(_:_:)``), and it sees them only while the
/// page that gives one away is (``look(_:)``); both only while the app is in front. The system asks
/// for the local network then, and at no other moment.
@MainActor @Observable
public final class Sharing {
    /// How it goes with the device that was chosen.
    public enum Delivery: Equatable, Sendable {
        case asking, waiting(digits: String), sent, declined, failed(NearbyEvent.Miss)

        public var pending: Bool {
            switch self {
            case .asking, .waiting: true
            default: false
            }
        }

        public var words: String? {
            switch self {
            case .asking: nil
            case .waiting: L("等对方接收")
            case .sent: L("已发给对方")
            case .declined: L("对方没有接收")
            case .failed(.unreachable): TextTable.text(.reason, "latency.connect")
            case .failed(.busy): L("对方正在看别人的分享")
            case .failed(.version): L("对方的版本不同，更新后再试")
            case .failed(.lost): L("断开了")
            }
        }
    }

    /// Those to choose from.
    public var devices: [NearbyDevice] {
        // One that was asked stays until it answered, also when it is not seen for a moment.
        guard let target, deliveries[target.id]?.pending == true, !seen.contains(where: { $0.id == target.id }) else { return seen }
        return seen + [target]
    }
    private var seen: [NearbyDevice] = []
    public private(set) var trouble: NearbyEvent.Trouble?
    /// Others can see this device.
    public var visible: Bool { shown && trouble == nil }
    /// By device.
    public private(set) var deliveries: [String: Delivery] = [:]
    /// The question on the screen.
    public private(set) var offer: NearbyOffer?

    /// A configuration that was accepted is here, or did not arrive.
    @ObservationIgnored public var received: @MainActor (ShareOpened) -> Void = { _ in }
    @ObservationIgnored public var missed: @MainActor () -> Void = {}

    @ObservationIgnored public let backend: (any ShareBackend)?
    @ObservationIgnored private let name: String
    @ObservationIgnored private var target: NearbyDevice?
    @ObservationIgnored private var accepted: String?
    @ObservationIgnored private var link: (any NearbyLink)?
    @ObservationIgnored private var listening: Task<Void, Never>?
    @ObservationIgnored private var active = false
    /// The pages that are open: those that take one in, and the one that gives one away.
    @ObservationIgnored private var doors: Set<UUID> = []
    @ObservationIgnored private var looking = false
    /// What the link was told of them.
    private var shown = false
    @ObservationIgnored private var looked = false

    public init(backend: (any ShareBackend)? = nil, name: String = "") {
        self.backend = backend
        self.name = name
    }

    /// The app came to the front or left it. A phone's sockets do not outlive that, so nothing is
    /// kept.
    public func setActive(_ active: Bool) {
        self.active = active
        settle()
    }

    /// The window is gone, and its pages with it, whether they said so or not.
    public func close() {
        doors = []
        setActive(false)
    }

    /// The user is back at the app, maybe from the system's question about the local network, which
    /// may refuse before it is answered, or from the settings.
    public func tryAgain() {
        guard trouble == .denied else { return }
        stop()
        settle()
    }

    /// The page `door` takes a configuration in, or not any more. One accepted meanwhile still
    /// arrives; one not answered yet is gone.
    public func receive(_ door: UUID, _ open: Bool) {
        if open { doors.insert(door) } else { doors.remove(door) }
        settle()
    }

    /// The page with the devices is open, or closes: what was asked is taken back.
    public func look(_ looking: Bool) {
        self.looking = looking
        if looking {
            deliveries = [:]
        } else {
            link?.tell(.cancel)
            (seen, deliveries, target) = ([], [:], nil)
        }
        settle()
    }

    /// Asks a device whether it wants this one; the one asked before is not any more.
    public func send(_ given: ShareOpened, to device: NearbyDevice) {
        if let target, deliveries[target.id]?.pending == true { deliveries[target.id] = nil }
        target = device
        guard let link else { return deliveries[device.id] = .failed(.lost) }
        deliveries[device.id] = .asking
        link.tell(.send(to: device.id, given))
    }

    public func cancel() {
        link?.tell(.cancel)
        if let target { deliveries[target.id] = nil }
        target = nil
    }

    public func answer(_ accept: Bool) {
        guard let offer else { return }
        self.offer = nil
        if accept { accepted = offer.id }
        link?.tell(.answer(offer: offer.id, accept: accept))
    }

    /// On the network as far as the pages that are open need it, and no longer.
    private func settle() {
        let show = !doors.isEmpty || accepted != nil
        guard active, show || looking else { return stop() }
        if link == nil {
            guard let backend else { return }
            guard let link = backend.nearby(as: name) else { return trouble = .failed }
            self.link = link
            trouble = nil
            listening = Task { [weak self] in
                for await event in link.events {
                    guard !Task.isCancelled else { return }
                    self?.happened(event)
                }
                if !Task.isCancelled { self?.broke() }
            }
        }
        if show != shown {
            shown = show
            link?.tell(show ? .show : .hide)
            if !show { offer = nil }
        }
        if looking != looked {
            looked = looking
            link?.tell(looking ? .look : .rest)
        }
    }

    private func stop() {
        listening?.cancel()
        link?.end()
        (listening, link, shown, looked) = (nil, nil, false, false)
        (seen, trouble, offer) = ([], nil, nil)
        if let target, deliveries[target.id]?.pending == true { deliveries[target.id] = .failed(.lost) }
        guard accepted != nil else { return }
        accepted = nil
        missed()
    }

    /// The other end went without being asked to.
    private func broke() {
        stop()
        trouble = .failed
    }

    private func happened(_ event: NearbyEvent) {
        switch event {
        case .devices(let now): if looking { seen = now }
        case .trouble(let now): trouble = now
        case .waiting(let digits): delivery(.waiting(digits: digits))
        case .declined: delivery(.declined)
        case .sent: delivery(.sent)
        case .failed(let why): delivery(.failed(why))
        case .offered(let new): offer = new
        case .withdrawn(let gone):
            if offer?.id == gone { offer = nil }
            guard accepted == gone else { return }
            accepted = nil
            missed()
            settle()
        case .received(let offer, let given):
            guard accepted == offer else { return }
            accepted = nil
            received(given)
            settle()
        }
    }

    private func delivery(_ now: Delivery) {
        // One taken back meanwhile has nothing more to say.
        if let target { deliveries[target.id] = now }
    }
}

/// The passphrase of a sealed configuration, asked for before it is read.
@MainActor @Observable
public final class SealedAsk {
    public var passphrase = "" { didSet { if passphrase != oldValue { error = nil } } }
    public private(set) var error: String?
    public private(set) var busy = false
    @ObservationIgnored private let text: String
    @ObservationIgnored private let backend: any ShareBackend

    /// Nil when there is none in `text`.
    public init?(_ text: String, by backend: (any ShareBackend)?) {
        guard let backend, ShareSealed.isIn(text) else { return nil }
        self.text = text
        self.backend = backend
    }

    public var ready: Bool { !busy && passphrase.contains { $0.isLetter || $0.isNumber } }

    /// What is in it; nil once ``error`` says why not.
    public func open() async -> ShareOpened? {
        guard ready else { return nil }
        busy = true
        defer { busy = false }
        do {
            return try await backend.open(text, passphrase: passphrase)
        } catch {
            self.error = (error as? ShareUnopened)?.words ?? KernelStore.message(error)
            return nil
        }
    }
}

/// The page that gives one configuration away: what is sent with other apps is sealed anew each
/// time it opens.
@MainActor @Observable
public final class ShareModel: Identifiable {
    /// What another app is given.
    public enum Parcel: Equatable, Sendable { case text(String), file(URL) }

    /// Longer than this a message is a nuisance, or cut off.
    static let longestMessage = 3000

    public let given: ShareOpened
    public let sharing: Sharing
    public private(set) var passphrase: String?
    public private(set) var parcel: Parcel?
    public private(set) var error: String?

    public init(_ given: ShareOpened, sharing: Sharing) {
        self.given = given
        self.sharing = sharing
    }

    public var title: String { L("分享「%@」", given.name) }

    public func appear() async {
        sharing.look(true)
        guard passphrase == nil, let backend = sharing.backend else { return }
        do {
            let sealed = try await backend.seal(given)
            parcel = try Self.parcel(sealed.text, name: given.name)
            passphrase = sealed.passphrase
        } catch {
            self.error = KernelStore.message(error)
        }
    }

    public func disappear() { sharing.look(false) }

    public func tap(_ device: NearbyDevice) {
        if sharing.deliveries[device.id]?.pending == true { sharing.cancel() } else { sharing.send(given, to: device) }
    }

    static func parcel(_ sealed: String, name: String, in folder: URL = FileManager.default.temporaryDirectory.appending(path: "share")) throws -> Parcel {
        // What was sent before is long read by whoever got it.
        try? FileManager.default.removeItem(at: folder)
        let message = L("用 Rivulet 打开：复制整段，粘贴到「导入」\n") + sealed
        guard message.count > longestMessage else { return .text(message) }
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let file = folder.appending(path: name + ".rivulet")
        try Data(sealed.utf8).write(to: file, options: .atomic)
        return .file(file)
    }
}

extension WindowModel {
    /// Saves what a device nearby gave as another configuration, and says so with the way to use
    /// it; `used` once that was taken. The import page it came over has nothing more to do.
    public func keep(_ given: ShareOpened, used: @escaping @MainActor () -> Void = {}) async {
        if let importer, importer.into == nil, importer.preview == nil, !importer.busy { self.importer = nil }
        do {
            let name = ImportPlan.profileName(given.name, taken: Set(try await store.profileNames()))
            _ = try await store.calls.call(Methods.profileCreate, NewProfile(config: given.text, name: name))
            await store.loadStopped()
            await config?.load()
            said.tell(L("已存为「%@」", name), undo: { [weak self] in Task { await self?.use(name, then: used) } }, undoing: L("使用"))
        } catch {
            said.fail(L("新建失败：%@", KernelStore.message(error)))
        }
    }

    private func use(_ name: String, then used: @escaping @MainActor () -> Void) async {
        let before = await store.currentProfile()
        do {
            _ = try await store.calls.call(Methods.profileSwitch, ProfileSelection(actor: KernelStore.actor, name: name))
        } catch {
            return said.fail(L("切换失败：%@", KernelStore.message(error)))
        }
        await store.loadStopped()
        await config?.load()
        used()
        // As after importing one.
        let words = TextTable.text(.message, "imported_using", ["name": name])
        guard let before, before != name else { return said.tell(words, about: name) }
        said.tell(
            words, about: name, undo: { [weak self] in Task { await self?.use(before, then: used) } },
            undoing: TextTable.text(.message, "use_again", ["name": before]))
    }
}
