#if os(macOS)
import Foundation
import Observation
import RivuletControl

/// Held by the service so navigating away during approval doesn't forget the
/// user's choice. No pasted address, configuration or flow is saved to defaults.
@MainActor @Observable
public final class FirstRun {
    public enum Step { case input, review, confirm, later, finished }
    public enum Mode: String, CaseIterable, Sendable {
        case proxy, tun, manual

        public var title: String {
            switch self {
            case .proxy: TextTable.text(.word, "capture_way.system_proxy")
            case .tun: TextTable.text(.word, "capture_way.tun")
            case .manual: L("仅启动服务")
            }
        }

        public func matches(_ status: CaptureStatus?) -> Bool {
            guard let status, !status.standby, !status.platformControlled else { return false }
            return status.actual.systemProxy == (self == .proxy) && status.actual.tun == (self == .tun)
                && CaptureLook(status).matches
        }
    }

    public var text = "" {
        didSet { if text != oldValue { (error, sealed) = (nil, nil) } }
    }
    /// What was given is sealed: its passphrase is asked for.
    public private(set) var sealed: SealedAsk?
    public var mode = Mode.proxy
    public private(set) var step = Step.input
    public private(set) var profile: FirstProfile?
    public private(set) var source: FirstProfile.Source?
    public private(set) var error: String?
    public private(set) var loading = false
    public private(set) var since: UInt64?
    public private(set) var legacy = false
    /// A configuration of another computer is to be followed. Only a running kernel can pair,
    /// so the example, which reaches everything directly, carries it until then.
    public private(set) var following = false
    private(set) var pending = false
    /// From the click to the end of the administrator's command.
    @ObservationIgnored private var installing = false
    @ObservationIgnored private var request: Task<Void, Never>?
    /// What opens something sealed; the app says.
    @ObservationIgnored public var share: (any ShareBackend)?

    public func show(fresh: Bool) -> Bool {
        step == .review || step == .confirm || (step == .input && fresh)
    }

    /// Back where 稍后再说 left it.
    public func resume() {
        if step == .later || step == .finished { step = source == nil ? .input : .review }
    }

    /// 稍后再说: what was read stays in memory for `resume`.
    public func later() {
        request?.cancel()
        request = nil
        loading = false
        error = nil
        step = .later
    }

    public func leave(_ next: Step) {
        request?.cancel()
        request = nil
        loading = false
        error = nil
        profile = nil
        source = nil
        legacy = false
        following = false
        sealed = nil
        if next != .input { text = "" }
        since = nil
        step = next
    }

    public func preview(_ candidate: FirstProfile.Source, service: ServiceController) {
        guard let kernel = service.env.bundledKernel else { error = L("安装包不完整，请重新安装 Rivulet"); return }
        leave(.input)
        if case .text(let text) = candidate, let broken = WebAddress.broken(text) { error = broken; return }
        if candidate.path == nil || candidate.fileName != nil, let text = try? candidate.input().text {
            sealed = SealedAsk(text, by: share)
            guard sealed == nil else { return }
        }
        loading = true
        request = Task {
            do {
                // A user's old local directory may also look like a sing-box
                // profile. Preserve its device settings and adjacent rule sets.
                if case .existing(let path) = candidate, service.env.isLegacy(path) {
                    guard service.env.convert(path) == nil else { throw FirstProfile.Failure.invalid }
                    legacy = true
                    source = candidate
                    step = .review
                    loading = false
                    request = nil
                    return
                }
                let result = try await FirstProfile.read(candidate, kernel: kernel)
                guard !Task.isCancelled else { return }
                review(result, from: candidate)
            } catch {
                guard !Task.isCancelled else { return }
                if case .file(let url) = candidate, service.env.isLegacy(url.path), service.env.convert(url.path) == nil {
                    // Preserve the older installer's conversion path.
                    legacy = true
                    source = candidate
                    step = .review
                } else {
                    self.error = (error as? FirstProfile.Failure ?? .invalid).words
                }
            }
            loading = false
            request = nil
        }
    }

    /// Reads what was sealed, with the passphrase as typed.
    public func open(_ service: ServiceController) {
        guard let sealed else { return }
        request = Task {
            guard let given = await sealed.open(), !Task.isCancelled else { return }
            take(given, service: service)
        }
    }

    /// Reviews what someone gave.
    public func take(_ given: ShareOpened, service: ServiceController) {
        guard let kernel = service.env.bundledKernel else { error = L("安装包不完整，请重新安装 Rivulet"); return }
        leave(.input)
        loading = true
        request = Task {
            do {
                let source = FirstProfile.Source.text(given.text)
                var read = try await FirstProfile.read(source, kernel: kernel)
                if !given.name.isEmpty { read.name = given.name }
                guard !Task.isCancelled else { return }
                review(read, from: source)
            } catch {
                guard !Task.isCancelled else { return }
                self.error = (error as? FirstProfile.Failure ?? .invalid).words
            }
            loading = false
            request = nil
        }
    }

    /// Takes another computer's configuration once this one is connected.
    public func follow(_ service: ServiceController) {
        guard let example = service.env.example else { return }
        leave(.input)
        source = .example(example)
        following = true
        step = .review
    }

    /// Whether to ask for the code now; once.
    public func takeFollowing() -> Bool {
        defer { following = false }
        return following
    }

    public func review(_ result: FirstProfile, from candidate: FirstProfile.Source) {
        profile = result
        source = candidate
        step = .review
    }

    /// Installs what was reviewed. The password prompt leaves the page usable, so what was
    /// reviewed is taken now; whoever left meanwhile is only told when it was installed.
    public func install(_ service: ServiceController) {
        guard let source, !installing, !service.busy else { return }
        error = nil
        guard !service.hasConfig else {
            error = L("已有系统配置，为避免覆盖，请回到首页。")
            return
        }
        let profile = profile, legacy = legacy, follow = following
        installing = true
        Task {
            defer { installing = false }
            do {
                let started: Bool
                if follow, let path = source.path {
                    started = await service.setUpConfig(.example(path))
                } else if let profile {
                    started = try await profile.install(source, service: service)
                } else if legacy, let path = source.path {
                    if case .existing = source {
                        started = await service.setUpConfig(.directory((path as NSString).deletingLastPathComponent))
                    } else {
                        started = await service.setUpConfig(.file(path))
                    }
                } else { return }
                if started {
                    leave(.confirm)
                    following = follow
                    pending = true
                    service.env.openAtLogin()
                } else if service.hasConfig {
                    leave(.confirm)
                    error = L("配置已写入，请修正检查报告中的问题后重试。")
                } else if step == .review {
                    error = service.note ?? L("尚未安装，仍可重试。")
                }
            } catch {
                if step == .review { self.error = L("配置检查未通过或文件已变动。请核对内容与引用的文件，重新预览。") }
            }
        }
    }

    public func retry(_ service: ServiceController) {
        guard !installing, !service.busy else { return }
        error = nil
        // The configuration was copied but the service did not start. Recheck the
        // installed file and keep first-install device settings, without another copy.
        guard service.hasConfig else { leave(.input); return }
        installing = true
        Task {
            pending = await service.setUpConfig(.file(ServiceEnvironment.systemConfig))
            if pending { service.env.openAtLogin() }
            installing = false
        }
    }

    /// The initial choice belongs to this service start, independent of which
    /// page is showing. Later actions in the toolbar or device settings win.
    func cancelPending() { pending = false }

    func applyPending(_ store: KernelStore) {
        guard pending, store.service?.state == .on, store.configPath == ServiceEnvironment.systemConfig else { return }
        apply(store)
    }

    public func apply(_ store: KernelStore) {
        guard (step == .confirm || pending), store.status.isOpen, store.captureLook != nil,
            store.device != nil, !store.deviceBusy, !store.captureBusy else { return }
        pending = false
        since = UInt64(Date().timeIntervalSince1970 * 1000)
        error = nil
        if !mode.matches(store.capture) {
            store.setCapture(systemProxy: mode == .proxy, tun: mode == .tun)
        }
    }
}
#endif
