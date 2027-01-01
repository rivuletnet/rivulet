// The system service is the macOS app's way of running the kernel (way B); iOS runs it in
// the network extension.
#if os(macOS)
import AppKit
import Foundation
import Observation
import RivuletControl
import Security
import ServiceManagement

/// What launchd knows of the app's service, as `SMAppService` reports it.
public enum DaemonStatus: Equatable, Sendable {
    case notRegistered
    case enabled
    case requiresApproval
    /// The bundle has no such launchd job (a build without the kernel).
    case notFound
}

/// Registers the app's launchd job; `SMAppService.daemon` in the app, a fake in tests.
@MainActor
public protocol DaemonRegistry: AnyObject {
    var status: DaemonStatus { get }
    func register() throws
    func unregister() async throws
    func openApprovalSettings()
}

/// Runs a shell command as root behind the system's administrator prompt. Uninstalling waits
/// for open connections to end, so the app must stay usable meanwhile: a runner that takes
/// time does it off the main thread.
@MainActor
public protocol AdminRunner {
    /// `purpose` is what the password is for, one sentence the prompt shows.
    func run(_ command: String, to purpose: String) async -> Result<Void, ServiceError>
}

public struct ServiceError: Error, Equatable, Sendable {
    public let message: String
    /// The user dismissed the password prompt: nothing ran, and nothing is to be said.
    public let cancelled: Bool
    public init(_ message: String, cancelled: Bool = false) {
        self.message = message
        self.cancelled = cancelled
    }
}

/// A service command that failed: the reason code's words for the pane (`ReasonText`), the
/// kernel's English for the tooltip, and whether a restart of the service is the way on.
///
/// The commands run with `--json`, which reports a failure as `{"error": {…}}` with the
/// control API's fields (`reason_code`, `params`, `message`). Other output (the shell, the
/// password prompt) is kept as it is, under the step's own words.
public struct ServiceFailure: Equatable, Sendable {
    public enum Step: Equatable, Sendable {
        case install, update, restart, uninstall, takeOver, setUpConfig
        /// Going on standby or resuming (`standby.set`).
        case stop, start

        /// What the administrator's password is for, in the prompt and before it.
        public var purpose: String {
            switch self {
            case .install, .setUpConfig, .start: L("安装系统服务，代理由它运行")
            case .update: L("更新系统服务")
            case .restart: L("重启系统服务")
            case .uninstall: L("卸载 Rivulet")
            case .takeOver, .stop: L("卸载系统服务，配置保留")
            }
        }
    }

    public let step: Step
    public let code: ReasonCode?
    public let params: [String: JSONValue]
    /// The kernel's own words, for the tooltip.
    public let detail: String

    public init(step: Step, output: String) {
        self.step = step
        if let error = Self.jsonError(in: output) {
            code = error.reasonCode
            params = error.params ?? [:]
            detail = error.message
        } else {
            let text = Self.clean(output)
            (code, params) = Self.legacyReason(text)
            detail = text
        }
    }

    /// A control call that failed (`standby.set`, `daemon.update`).
    public init(step: Step, error: any Error) {
        self.step = step
        if let e = error as? RpcError {
            code = e.reasonCode
            params = e.params ?? [:]
            detail = e.message
        } else {
            code = nil
            params = [:]
            detail = error.localizedDescription
        }
    }

    /// Whether restarting the service (`rivulet service install --restart`) finishes the job:
    /// the new kernel is installed, but the running one cannot hand the service over to it.
    public var needsRestart: Bool {
        step == .update && (code == .serviceHandoverIncompatible || code == .serviceUpgradeUnsupported)
    }

    /// The pane's words: `交接版本不同 · 1 → 2`, `配置无效`, or the step's (`更新失败`).
    public var text: String {
        if let code, let phrase = ReasonText.phrase(code, params) { return phrase }
        switch step {
        case .install: return L("安装失败")
        case .update: return L("更新失败")
        case .restart: return L("重启失败")
        case .uninstall: return L("卸载失败")
        case .takeOver: return L("卸载命令行服务失败")
        case .setUpConfig: return L("放配置失败")
        case .stop: return L("停止失败")
        case .start: return TextTable.text(.reason, "overlay.start_failed")
        }
    }

    /// The `{"error": {…}}` line `--json` prints on failure.
    static func jsonError(in output: String) -> RpcError? {
        struct Failure: Decodable { let error: RpcError }
        for line in output.split(separator: "\n").reversed() where line.hasPrefix("{") {
            if let f = try? JSONDecoder().decode(Failure.self, from: Data(line.utf8)) { return f.error }
        }
        return nil
    }

    /// Output without `--json`: the handover mismatch and an old kernel still say so in
    /// words (`… uses handover version 2, this one (a) version 1 …`).
    static func legacyReason(_ text: String) -> (ReasonCode?, [String: JSONValue]) {
        if text.contains("handover version") {
            func number(_ pattern: String) -> JSONValue? {
                guard let r = text.range(of: pattern, options: .regularExpression),
                    let n = text[r].split(separator: " ").last.flatMap({ Int($0) })
                else { return nil }
                return .number(Double(n))
            }
            var params: [String: JSONValue] = [:]
            params["running_handover_version"] = number(#"this one \([^)]*\) version \d+"#)
            params["new_handover_version"] = number(#"uses handover version \d+"#)
            return (.serviceHandoverIncompatible, params)
        }
        if text.contains("cannot upgrade itself") { return (.serviceUpgradeUnsupported, [:]) }
        return (nil, [:])
    }

    /// Without the command's `rivulet: ` prefix and surrounding blank space.
    static func clean(_ text: String) -> String {
        text.split(separator: "\n").map { line in
            line.hasPrefix("rivulet: ") ? String(line.dropFirst("rivulet: ".count)) : String(line)
        }.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
    }
}

/// What the app needs to know about its own bundle and the system.
public struct ServiceEnvironment: Sendable {
    /// The kernel in the bundle (`Contents/Helpers/rivulet`), if there is one.
    public var bundledKernel: String?
    /// Whether the app runs from an `.app` bundle (not `swift run` while developing).
    public var inBundle = true
    /// Whether the user wants the service on, remembered across launches: what the app
    /// works towards when launchd says otherwise (approval granted later, a job left
    /// disabled).
    public var wanted: @Sendable () -> Bool = { UserDefaults.standard.bool(forKey: "serviceWanted") }
    public var setWanted: @Sendable (Bool) -> Void = { UserDefaults.standard.set($0, forKey: "serviceWanted") }
    /// The kernel this app carried when it last ran: another one means the user put a new
    /// app in the old one's place.
    public var carried: @Sendable () -> String? = { nil }
    public var setCarried: @Sendable (String) -> Void = { _ in }
    /// Register the service with `SMAppService` instead of installing it with the
    /// administrator password (`-useSMAppService YES`; off until verified on a real Mac).
    public var useSMAppService = UserDefaults.standard.bool(forKey: "useSMAppService")
    /// The kernel's build the bundle carries (`RivuletKernelBuild` in Info.plist).
    public var bundledBuild: String?
    /// Whether a service installed with `rivulet service install` exists.
    public var cliServiceInstalled: @Sendable () -> Bool
    /// Why registering cannot work in this build, if it cannot (an ad-hoc signature).
    public var signingProblem: String?
    /// Whether the service's configuration file exists.
    public var systemConfigExists: @Sendable () -> Bool
    /// A configuration the user already has (`~/.config/rivulet/config.jsonc`), if any.
    public var existingConfig: @Sendable () -> String?
    /// The example configuration in the bundle.
    public var example: String?
    /// Checks a configuration file with the bundled kernel (`rivulet config check`): nil when it
    /// is valid, else what is wrong.
    public var check: @Sendable (String) -> String?
    /// Converts a legacy configuration file offline (`rivulet config convert`), writing nothing: nil
    /// when it converts, else the report.
    public var convert: @Sendable (String) -> String?
    /// Whether a configuration file is in the legacy layout, which the kernel converts in
    /// place when it starts.
    public var isLegacy: @Sendable (String) -> Bool
    /// This user's device settings (`device.jsonc` in the user's state directory), if any:
    /// a first install hands them to the service.
    public var deviceSettings: @Sendable () -> String?
    /// The user logged in, who owns the copied configuration so an editor can save it.
    public var userName: String
    /// The first directory on the way to the service's configuration that someone other than
    /// root could replace, if any (see `ServiceController.unsafeAncestor`).
    public var unsafeConfigAncestor: @Sendable () -> String?
    /// Opens the app at login from now on, once it is set up; a refusal shows in the settings.
    public var openAtLogin: @MainActor @Sendable () -> Void = {}
    /// Where the command `rivulet` goes; nil in a build that cannot offer it.
    public var command: CommandLink.Places?

    public init(
        bundledKernel: String?, bundledBuild: String?, cliServiceInstalled: @escaping @Sendable () -> Bool,
        signingProblem: String?, systemConfigExists: @escaping @Sendable () -> Bool = { true },
        existingConfig: @escaping @Sendable () -> String? = { nil }, example: String? = nil,
        check: @escaping @Sendable (String) -> String? = { _ in nil },
        convert: @escaping @Sendable (String) -> String? = { _ in nil },
        isLegacy: @escaping @Sendable (String) -> Bool = { _ in false },
        deviceSettings: @escaping @Sendable () -> String? = { nil }, userName: String = NSUserName(),
        unsafeConfigAncestor: @escaping @Sendable () -> String? = {
            ServiceController.unsafeAncestor(of: ServiceEnvironment.systemConfigDir)
        },
        inBundle: Bool = true
    ) {
        self.inBundle = inBundle
        self.bundledKernel = bundledKernel
        self.bundledBuild = bundledBuild
        self.cliServiceInstalled = cliServiceInstalled
        self.signingProblem = signingProblem
        self.systemConfigExists = systemConfigExists
        self.existingConfig = existingConfig
        self.example = example
        self.check = check
        self.convert = convert
        self.isLegacy = isLegacy
        self.deviceSettings = deviceSettings
        self.userName = userName
        self.unsafeConfigAncestor = unsafeConfigAncestor
    }

    /// The service the command line installs (`docs/reference/cli.md`), and where earlier builds put
    /// it (the label `rivulet`; `rivulet service install` replaces it).
    public static let cliPlist = "/Library/LaunchDaemons/dev.rivulet.service.plist"
    public static let oldCliPlist = "/Library/LaunchDaemons/rivulet.plist"
    /// Where both services read their configuration (the plist and `rivulet service install`).
    public static let systemConfigDir = "/usr/local/etc/rivulet"
    public static let systemConfig = systemConfigDir + "/config.jsonc"
    /// Where `rivulet run` looks as an ordinary user.
    public static var userConfig: String {
        let base = ProcessInfo.processInfo.environment["XDG_CONFIG_HOME"] ?? (NSHomeDirectory() + "/.config")
        return base + "/rivulet/config.jsonc"
    }

    /// Where `rivulet run` keeps an ordinary user's state, device settings included.
    public static var userDeviceSettings: String {
        let base = ProcessInfo.processInfo.environment["XDG_STATE_HOME"] ?? (NSHomeDirectory() + "/.local/state")
        return base + "/rivulet/device.jsonc"
    }

    /// Runs the bundled kernel's `config check` on a file; nil when it passes.
    public static func runCheck(kernel: String, config: String) -> String? {
        func check(_ file: [String]) -> String? {
            run(kernel: kernel, ["config", "check"] + file, failure: L("配置检查没有通过"))
        }
        guard let problem = check([config]) else { return nil }
        // A preview may carry an installed, older kernel, whose command takes the file as an option.
        return problem.contains("unexpected argument") ? check(["--config", config]) : problem
    }

    /// Runs the bundled kernel's offline `config convert` on a file; nil when it converts. The
    /// converted text goes nowhere: the kernel converts the file itself when it starts.
    static func runConvert(kernel: String, config: String) -> String? {
        run(kernel: kernel, ["config", "convert", config], failure: L("旧格式配置转换没有通过"))
    }

    /// Whether the file reads as the legacy layout (`rivulet_config::structure::legacy`).
    static func legacyFile(_ path: String) -> Bool {
        guard let text = try? String(contentsOfFile: path, encoding: .utf8), let v = ConfigText.parse(text) else { return false }
        return Profile.isLegacy(v)
    }

    /// The kernel the app can run for offline work: its own, else the service's.
    public var offlineKernel: String? {
        if let bundledKernel { return bundledKernel }
        let installed = "/usr/local/libexec/rivulet/rivulet"
        return FileManager.default.isExecutableFile(atPath: installed) ? installed : nil
    }

    /// Hashes a panel password with the kernel's `rivulet passwd`, the password on its
    /// standard input; the hash, or why there is none.
    public static func hashPassword(_ password: String, kernel: String) async -> Result<String, HashFailure> {
        await Task.detached {
            let p = Process()
            p.executableURL = URL(fileURLWithPath: kernel)
            p.arguments = ["passwd"]
            let input = Pipe()
            let out = Pipe()
            let err = Pipe()
            p.standardInput = input
            p.standardOutput = out
            p.standardError = err
            do { try p.run() } catch { return .failure(HashFailure(message: error.localizedDescription)) }
            input.fileHandleForWriting.write(Data((password + "\n").utf8))
            try? input.fileHandleForWriting.close()
            let data = out.fileHandleForReading.readDataToEndOfFile()
            let problem = err.fileHandleForReading.readDataToEndOfFile()
            p.waitUntilExit()
            let hash = String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
            guard p.terminationStatus == 0, hash.hasPrefix("$argon2") else {
                let why = String(decoding: problem, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
                return .failure(HashFailure(message: why.isEmpty ? L("生成密码哈希失败") : why))
            }
            return .success(hash)
        }.value
    }

    public struct HashFailure: Error, Equatable, Sendable {
        public var message: String
    }

    /// Runs the bundled kernel with `arguments`; nil when it succeeds, else what it printed.
    private static func run(kernel: String, _ arguments: [String], failure: String) -> String? {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: kernel)
        p.arguments = arguments
        let out = Pipe()
        p.standardOutput = out
        p.standardError = out
        do { try p.run() } catch { return error.localizedDescription }
        let data = out.fileHandleForReading.readDataToEndOfFile()
        p.waitUntilExit()
        guard p.terminationStatus != 0 else { return nil }
        let text = String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
        return text.isEmpty ? failure : text
    }

    /// The build of the kernel at `path`, as it reports it (`rivulet --version` prints
    /// `rivulet <build>`, the same build `daemon.info` reports). Nil when it cannot be run
    /// or is too old to print its build (it printed the version alone, without `+`).
    nonisolated static func kernelBuild(at path: String) -> String? {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: path)
        p.arguments = ["--version"]
        let out = Pipe()
        p.standardOutput = out
        p.standardError = FileHandle.nullDevice
        do { try p.run() } catch { return nil }
        let data = out.fileHandleForReading.readDataToEndOfFile()
        p.waitUntilExit()
        guard p.terminationStatus == 0 else { return nil }
        let words = String(decoding: data, as: UTF8.self).split(whereSeparator: \.isWhitespace)
        guard words.count == 2, words[0] == "rivulet", words[1].contains("+") else { return nil }
        return String(words[1])
    }

    @MainActor
    public static func current() -> ServiceEnvironment {
        let kernel = Bundle.main.bundleURL.appending(path: "Contents/Helpers/rivulet").path
        let problem: String?
        switch LoginItem.signing {
        case .signed: problem = nil
        case .notBundled: problem = L("非 App 包")
        case .unsigned, .adHoc: problem = L("临时签名（ad-hoc），系统不接受注册服务")
        }
        let hasKernel = FileManager.default.isExecutableFile(atPath: kernel)
        let inBundle = Bundle.main.bundleURL.pathExtension == "app"
        let example = Bundle.main.url(forResource: "minimal", withExtension: "jsonc", subdirectory: "examples")?.path
        var env = ServiceEnvironment(
            bundledKernel: hasKernel ? kernel : nil,
            // What the bundled kernel says it is: the Info.plist key is written when the
            // bundle is assembled and can name another build than the file carries (a
            // kernel given ready-made, a commit that changed only documents); comparing it
            // offered upgrades to the very build that was running.
            bundledBuild: (hasKernel ? kernelBuild(at: kernel) : nil)
                ?? Bundle.main.object(forInfoDictionaryKey: "RivuletKernelBuild") as? String,
            cliServiceInstalled: { [cliPlist, oldCliPlist].contains { FileManager.default.fileExists(atPath: $0) } },
            signingProblem: problem,
            systemConfigExists: { FileManager.default.fileExists(atPath: systemConfig) },
            existingConfig: { FileManager.default.fileExists(atPath: userConfig) ? userConfig : nil },
            example: example,
            check: { runCheck(kernel: kernel, config: $0) },
            convert: { runConvert(kernel: kernel, config: $0) },
            isLegacy: { legacyFile($0) },
            deviceSettings: { FileManager.default.fileExists(atPath: userDeviceSettings) ? userDeviceSettings : nil },
            inBundle: inBundle)
        if hasKernel { env.command = CommandLink.Places(kernel: kernel) }
        env.openAtLogin = { LoginItem.turnOn() }
        env.carried = { UserDefaults.standard.string(forKey: "carriedKernel") }
        env.setCarried = { UserDefaults.standard.set($0, forKey: "carriedKernel") }
        return env
    }
}

/// Installs, starts and stops the kernel as a system service through the app.
/// Installing asks for the administrator password once; after that the switch puts the
/// kernel on standby and back (`standby.set`), which undoes and redoes its network
/// changes without the password.
@MainActor @Observable
public final class ServiceController {
    public enum State: Equatable, Sendable {
        /// The bundle has no kernel or no launchd job.
        case unavailable
        /// A service installed from the command line runs the kernel; the app connects to it.
        case commandLine
        case off
        /// Registered, waiting for the user to allow it in System Settings.
        case awaitingApproval
        case on
    }

    public private(set) var state: State = .off
    /// The last thing worth telling the user, in words.
    public private(set) var message: String?
    /// The last service command that failed (install, update, restart, uninstall).
    public private(set) var failure: ServiceFailure?
    /// What the install right after setting up the configuration passes along.
    @ObservationIgnored private var firstInstall: (config: String, device: String?)?

    /// What the pane says under the service's state: the failure's few words, or the message.
    public var note: String? { failure?.text ?? message }
    @ObservationIgnored private var waiters: [CheckedContinuation<Void, Never>] = []
    public private(set) var busy = false {
        didSet {
            guard !busy else { return }
            for waiter in waiters { waiter.resume() }
            waiters.removeAll()
        }
    }
    /// The app is being uninstalled: nothing is offered to start or stop any more.
    public private(set) var uninstalling = false
    /// When the user last started the service, to tell "starting" from "failed".
    public private(set) var startedAt: Date? {
        didSet { onStarted?() }
    }
    /// Called when the service was just started: there is a kernel to connect to in a moment.
    @ObservationIgnored public var onStarted: (() -> Void)?
    /// A kernel upgrade to the bundled one (`daemon.upgrade`), while it runs and after.
    public enum Upgrade: Equatable, Sendable {
        case running
        case done(build: String)
        case failed(String)
    }

    public private(set) var upgrade: Upgrade?
    /// Asks the kernel to replace itself with the executable at a path, answering the new
    /// build (`daemon.upgrade`); set by the app, nil in tests that do not upgrade.
    @ObservationIgnored public var upgrader: (@MainActor (String) async throws -> String)?

    /// Whether the installed service's kernel is on standby, as it last reported.
    public private(set) var standby = false
    /// Puts the kernel on standby or back (`standby.set`), answering its state; set by the
    /// app, nil in tests that do not switch.
    @ObservationIgnored public var standbySetter: (@MainActor (Bool) async throws -> Bool)?
    /// Has the kernel install the bundled kernel as the service's program and hand over to
    /// it, or restart on it (`daemon.update`); set by the app.
    @ObservationIgnored public var updater: (@MainActor (_ binary: String, _ restart: Bool) async throws -> Void)?

    /// Turning the service on found no configuration: the home page shows the guide.
    public private(set) var needsConfig = false
    public let firstRun = FirstRun()
    /// The command `rivulet` in the user's terminals; nil in a build that cannot offer it.
    public let command: CommandLink?
    /// Called when the service needs a configuration first, to show the guide.
    @ObservationIgnored public var onNeedsConfig: (() -> Void)?

    @ObservationIgnored public let registry: DaemonRegistry
    @ObservationIgnored let admin: AdminRunner
    @ObservationIgnored public let env: ServiceEnvironment
    /// Called before the service is stopped on purpose, so the lost connection is no alarm.
    @ObservationIgnored public var willStop: (() -> Void)?
    @ObservationIgnored private var restartedFor: String?
    /// The start installed the service: the kernel resumes if it comes up on standby.
    @ObservationIgnored private var resumeAfterInstall = false
    /// The build the last upgrade brought: the bundled kernel is that build, whatever the
    /// bundle says, so the kernel reporting it is not a mismatch to upgrade again.
    @ObservationIgnored private var upgradedTo: String?
    /// The app was replaced by one with another kernel since it last ran.
    @ObservationIgnored private var replaced = false

    /// A registered service may still be launching when the login item opens.
    public private(set) var waitingForKernel = false

    public init(registry: DaemonRegistry, admin: AdminRunner, env: ServiceEnvironment, loginGrace: Duration = .seconds(30)) {
        self.registry = registry
        self.admin = admin
        self.env = env
        command = env.command.map { CommandLink(places: $0, admin: admin) }
        if let bundled = env.bundledBuild {
            replaced = env.carried().map { $0 != bundled } ?? false
            env.setCarried(bundled)
        }
        refresh()
        if state == .on {
            waitingForKernel = true
            Task { [weak self] in
                try? await Task.sleep(for: loginGrace)
                if self?.waitingForKernel == true { self?.waitingForKernel = false }
            }
        }
    }

    /// Reads the state again (the user may have approved in System Settings meanwhile).
    public func refresh() {
        if adminMode {
            // Without a team signature the app manages the command line's service instead.
            state = env.cliServiceInstalled() ? .on : .off
            return
        }
        if env.cliServiceInstalled() {
            state = .commandLine
            return
        }
        guard env.bundledKernel != nil else {
            state = .unavailable
            return
        }
        let before = state
        defer {
            // Approved in System Settings since: the service starts now.
            if before == .awaitingApproval && state == .on {
                startedAt = Date()
                message = nil
            }
        }
        switch registry.status {
        case .enabled: state = .on
        case .requiresApproval: state = .awaitingApproval
        // A job never registered is often reported as `.notFound` rather than
        // `.notRegistered`; the plist is in the bundle (checked at build time), so treat it
        // as off and let `register()` say what is wrong if anything is.
        case .notRegistered, .notFound: state = .off
        }
    }

    /// Whether the switch shows on: the service runs and its kernel is not on standby.
    public var isOn: Bool {
        (state == .on && !standby) || state == .awaitingApproval
    }

    /// The kernel said whether it is on standby (`daemon.info`, `capture_changed`). A
    /// service installed again keeps the standby it was uninstalled with: the start that
    /// installed it resumes it.
    public func standbyReported(_ on: Bool) {
        if waitingForKernel { waitingForKernel = false }
        standby = on
        guard resumeAfterInstall else { return }
        resumeAfterInstall = false
        if on, state == .on, !busy, let standbySetter { setStandby(false, standbySetter) }
    }

    /// Whether the menu bar switch can be used.
    public var switchable: Bool {
        state != .unavailable && state != .commandLine && !busy
    }

    /// A build that cannot register with `SMAppService` (no team signature) but carries the
    /// kernel: the switch installs and uninstalls `rivulet service` with the administrator
    /// password instead.
    ///
    /// This is the default for every build: the same `rivulet service install` the command
    /// line uses, tested with launchd in the VMs, and no approval in System Settings.
    /// `SMAppService` is used only with `-useSMAppService YES` on a team-signed build.
    public var adminMode: Bool {
        env.bundledKernel != nil && (env.signingProblem != nil || !env.useSMAppService)
    }

    /// The running kernel's build when the bundled one is newer (admin mode): the settings
    /// offer to install it, which upgrades the service in place.
    public private(set) var kernelUpdate: String?

    /// Why the app cannot run the kernel as a service, from the facts: only ever when the
    /// bundle has no kernel (a registry that does not know the job yet is `.off`).
    public var unavailableReason: String {
        guard env.bundledKernel == nil else { return "" }
        return env.inBundle ? L("未带内核（RIVULET_NO_KERNEL=1）") : L("非 App 包（swift run）")
    }

    /// Whether the service has its configuration file.
    public var hasConfig: Bool { env.systemConfigExists() }

    /// The switch's tooltip: what it does, or why it cannot be used.
    public var help: String {
        switch state {
        case .unavailable: unavailableReason
        case .commandLine: L("命令行服务")
        case .off where adminMode: L("安装系统服务（管理员密码）")
        case .on where adminMode: ""
        case .off: L("注册系统服务")
        case .awaitingApproval: TextTable.text(.word, "tailscale_state.needs_approval")
        case .on: L("注销系统服务")
        }
    }

    /// The menu bar switch.
    public func set(_ on: Bool) {
        refresh()
        guard switchable else { return }
        if on { start() } else { stop() }
    }

    /// Registers the service, or asks for approval again.
    public func start() {
        failure = nil
        guard env.systemConfigExists() else {
            needsConfig = true
            message = L("没有配置文件")
            onNeedsConfig?()
            return
        }
        needsConfig = false
        if adminMode, state == .on, let standbySetter {
            setStandby(false, standbySetter)
            return
        }
        if adminMode {
            busy = true
            let first = firstInstall
            firstInstall = nil
            Task {
                // Uninstalling took this back, and the configuration it kept needs no setting up.
                if await installWithPassword(config: first?.config, deviceSettings: first?.device) { env.openAtLogin() }
            }
            return
        }
        env.setWanted(true)
        do {
            try registry.register()
            startedAt = Date()
            message = nil
        } catch {
            message = L("注册系统服务失败：%@", error.localizedDescription)
        }
        refresh()
        if state == .awaitingApproval {
            message = L("等待批准：系统设置 > 通用 > 登录项与扩展")
            registry.openApprovalSettings()
        }
    }

    /// Puts the kernel on standby; with `SMAppService`, unregisters the service and launchd
    /// stops the kernel.
    public func stop() {
        firstRun.cancelPending()
        if adminMode, state == .on, let standbySetter {
            setStandby(true, standbySetter)
            return
        }
        env.setWanted(false)
        if adminMode {
            uninstallWithPassword()
            return
        }
        busy = true
        willStop?()
        Task {
            defer { busy = false }
            do {
                try await registry.unregister()
                message = nil
            } catch {
                message = L("注销系统服务失败：%@", error.localizedDescription)
            }
            refresh()
        }
    }

    /// Stops the service and waits for it; whether it stopped. A refusal, or a password
    /// prompt sent away, leaves it running with ``note`` saying so.
    public func stopAndWait() async -> Bool {
        set(false)
        // The fallback for older kernels may start another operation immediately.
        while busy { await withCheckedContinuation { waiters.append($0) } }
        return !isOn
    }

    /// Standby on or off. A kernel from before standby does not know the method: stopping
    /// then uninstalls the service as before, and starting has nothing to do.
    private func setStandby(_ on: Bool, _ setter: @escaping @MainActor (Bool) async throws -> Bool) {
        busy = true
        failure = nil
        Task {
            do {
                standby = try await setter(on)
                busy = false
                message = nil
                if !on { startedAt = Date() }
            } catch let e as RpcError where e.code == -32601 {
                busy = false
                if on {
                    env.setWanted(false)
                    uninstallWithPassword()
                }
            } catch {
                busy = false
                failure = ServiceFailure(step: on ? .stop : .start, error: error)
                message = nil
            }
        }
    }

    /// Takes out of the system what the app put there, behind one administrator prompt: the
    /// service, which gives the network back, and the command `rivulet`; with `records`, the
    /// configurations and everything kept about them as well. Whether all of it is gone.
    /// The app and what it has in the user's Library are left to the caller.
    public func uninstall(deleting records: Bool) async -> Bool {
        guard !busy else { return false }
        busy = true
        uninstalling = true
        defer { busy = false }
        failure = nil
        env.setWanted(false)
        if registeredByApp {
            willStop?()
            try? await registry.unregister()
        }
        let link = command?.uninstall()
        if let kernel = env.bundledKernel, state != .off || records || link != nil {
            willStop?()
            var command = Self.json("\(Self.quote(kernel)) service uninstall" + (records ? " --purge" : ""))
            if let link { command += " && \(link)" }
            if records { command += " && /bin/rm -rf \(Self.quote(ServiceEnvironment.systemConfigDir))" }
            if case .failure(let e) = await admin.run(command, to: ServiceFailure.Step.uninstall.purpose) {
                uninstalling = false
                fail(.uninstall, e)
                refresh()
                return false
            }
        }
        self.command?.removed()
        message = nil
        refresh()
        return true
    }

    /// The rest of ``uninstall(deleting:)``: the app itself; set by the app.
    @ObservationIgnored public var leave: (@MainActor (_ records: Bool) async -> Void)?

    /// Moves a service installed from the command line to the app: uninstalls it behind
    /// the administrator prompt (configuration, state and cache stay), then registers.
    public func takeOver() {
        guard state == .commandLine, !busy else { return }
        uninstallWithPassword(.takeOver) { [self] in
            if state == .commandLine {
                message = L("命令行服务未能卸载")
            } else {
                start()
            }
        }
    }

    /// Records a failed command; a dismissed password prompt is no failure.
    private func fail(_ step: ServiceFailure.Step, _ error: ServiceError) {
        guard !error.cancelled else { return }
        failure = ServiceFailure(step: step, output: error.message)
        message = nil
    }

    /// After an upgrade the service still runs the old kernel: restart it once (unregister,
    /// register) so launchd starts the bundled one. On failure the app keeps the connection.
    public func kernelReported(build: String) {
        guard state == .on, let bundled = env.bundledBuild, !build.isEmpty else { return }
        if adminMode {
            // The password is asked for when the user chooses to update, not at launch.
            kernelUpdate = build == bundled ? nil : build
            if build == bundled, case .running? = upgrade { upgrade = .done(build: build) }
            if build != bundled, replaced { followReplacedApp() }
            return
        }
        guard build != bundled, build != upgradedTo else { return }
        // An upgrade under way reconnects with the old build first; it is no new mismatch.
        guard upgrade != .running else { return }
        guard restartedFor != build else {
            message = L("换内核后仍是旧版本（%@，App 带 %@）", build, bundled)
            return
        }
        restartedFor = build
        guard let upgrader, let kernel = env.bundledKernel else {
            reregister(bundled: bundled)
            return
        }
        upgrade = .running
        message = nil
        Task {
            do {
                let newBuild = try await upgrader(kernel)
                upgradedTo = newBuild
                upgrade = .done(build: newBuild)
                message = nil
                // The note stays a minute, then the subtitle is the usual one again.
                try? await Task.sleep(for: .seconds(60))
                if upgrade == .done(build: newBuild) { upgrade = nil }
            } catch {
                if Self.restartInstead(error) {
                    upgrade = nil
                    reregister(bundled: bundled)
                } else {
                    let text = (error as? RpcError).map { ReasonText.text($0.reasonCode, $0.params, message: $0.message) }
                        ?? error.localizedDescription
                    upgrade = .failed(text)
                    message = L("换内核失败 · %@", text)
                }
            }
        }
    }

    /// Whether a failed upgrade should become a restart of the service: the kernel is too
    /// old to know `daemon.upgrade` (or cannot upgrade itself), or the two kernels speak
    /// different handover versions. Any other failure is shown, not worked around.
    nonisolated static func restartInstead(_ error: any Error) -> Bool {
        guard let e = error as? RpcError else { return false }
        if e.code == -32601 || e.code == ErrorCode.unsupported { return true }
        if e.reasonCode == .serviceHandoverIncompatible || e.reasonCode == .serviceUpgradeUnsupported { return true }
        // Kernels before the reason codes say so only in words.
        return e.message.contains("handover version")
    }

    /// The old way: unregister and register again, so launchd starts the bundled kernel.
    func reregister(bundled: String) {
        busy = true
        willStop?()
        Task {
            defer { busy = false }
            do {
                try await registry.unregister()
                try registry.register()
                message = L("已换成内核 %@", bundled)
            } catch {
                message = L("重启服务失败：%@", error.localizedDescription)
            }
            refresh()
        }
    }

    /// Reads the state again and works towards what the user asked for: a service the user
    /// turned on but launchd reports as not registered (left disabled, or approval granted
    /// after the switch) is registered again. Called when the app becomes active and when
    /// the settings pane shows.
    public func reconcile() {
        refresh()
        guard !adminMode, !busy, env.wanted(), state == .off, env.systemConfigExists() else { return }
        do {
            try registry.register()
            startedAt = Date()
        } catch {
            message = L("注册系统服务失败：%@", error.localizedDescription)
        }
        refresh()
    }

    // MARK: Without a team signature

    /// `rivulet service install` behind the administrator prompt; with `restart`, the
    /// running service is restarted on the bundled kernel instead of upgraded in place.
    /// Answers whether it went through (a dismissed prompt did not).
    @discardableResult
    func installWithPassword(
        config: String? = nil, deviceSettings: String? = nil, restart: Bool = false, step: ServiceFailure.Step = .install
    ) async -> Bool {
        guard let kernel = env.bundledKernel else { return false }
        busy = true
        defer { busy = false }
        failure = nil
        if registeredByApp { try? await registry.unregister() }
        let command = Self.installCommand(kernel: kernel, config: config, deviceSettings: deviceSettings, restart: restart)
        let ok: Bool
        switch await admin.run(command, to: step.purpose) {
        case .success:
            installed(step)
            ok = true
        case .failure(let e):
            fail(step, e)
            ok = false
        }
        refresh()
        return ok
    }

    /// A service registered by an earlier build with SMAppService is in the way:
    /// `rivulet service install` refuses to run beside it.
    private var registeredByApp: Bool { registry.status == .enabled || registry.status == .requiresApproval }

    private static func installCommand(kernel: String, config: String?, deviceSettings: String?, name: String? = nil, download: String? = nil, restart: Bool = false) -> String {
        var command = "\(quote(kernel)) service install --allow-console-user"
        if let config { command += " --config \(quote(config))" }
        if let deviceSettings { command += " --device-settings \(quote(deviceSettings))" }
        if let name { command += " --name=\(quote(name))" }
        if let download { command += " --download \(quote(download))" }
        if restart { command += " --restart" }
        return json(command)
    }

    private func installed(_ step: ServiceFailure.Step) {
        startedAt = Date()
        message = nil
        kernelUpdate = nil
        resumeAfterInstall = step == .install
    }

    /// Installs the bundled kernel over the running service: `rivulet service install`
    /// copies it to `/usr/local/libexec/rivulet` and upgrades the running service in place
    /// (no network change). Works for signed and ad-hoc builds alike, unlike `daemon.upgrade`
    /// with the bundle's path, which the kernel only accepts from a team-signed bundle.
    ///
    /// The kernel installs it itself (`daemon.update`), with no password, when its own team signed
    /// it or it is the one of a release the kernel verified; the password is asked for only when
    /// the kernel cannot (an older one, a build from elsewhere).
    public func updateKernel(config: String? = nil) {
        // One update at a time: a second click while it runs does nothing.
        guard adminMode, state == .on, upgrade != .running, !busy else { return }
        upgrade = .running
        busy = true
        Task {
            switch await selfUpdate(restart: false) {
            case .done: finishUpgrade(true)
            case .failed: finishUpgrade(false)
            case .password: finishUpgrade(await installWithPassword(config: config, step: .update))
            }
        }
    }

    /// A new app brings its kernel along: replacing the app was the user's word for it. Only
    /// the kernel itself installs it here; what needs the password waits for the button, and
    /// so does a kernel swapped in some other way since.
    private func followReplacedApp() {
        guard state == .on, upgrade != .running, !busy else { return }
        replaced = false
        upgrade = .running
        busy = true
        Task {
            switch await selfUpdate(restart: false) {
            case .done: finishUpgrade(true)
            case .failed: finishUpgrade(false)
            case .password:
                upgrade = nil
                busy = false
            }
        }
    }

    private enum SelfUpdate { case done, failed, password }

    /// `daemon.update` with the bundled kernel; `.password` when the running kernel cannot.
    private func selfUpdate(restart: Bool) async -> SelfUpdate {
        guard let updater, let kernel = env.bundledKernel else { return .password }
        failure = nil
        do {
            try await updater(kernel, restart)
            kernelUpdate = nil
            message = nil
            if restart { startedAt = Date() }
            busy = false
            return .done
        } catch {
            if Self.passwordInstead(error) { return .password }
            failure = ServiceFailure(step: restart ? .restart : .update, error: error)
            busy = false
            return .failed
        }
    }

    /// Whether a failed `daemon.update` should become the administrator's install: the kernel
    /// does not know the method, cannot install this program itself, or refuses it: a build other
    /// than the release it verified is the administrator's to decide.
    nonisolated static func passwordInstead(_ error: any Error) -> Bool {
        guard let e = error as? RpcError else { return false }
        if e.code == -32601 { return true }
        switch e.reasonCode {
        case .serviceUpdateUnsupported?, .serviceUpdateSignature?, .serviceUpdateSource?, .servicePermissionDenied?: return true
        default: return false
        }
    }

    /// Restarts the service on the bundled kernel (`rivulet service install --restart`),
    /// for when it cannot be upgraded in place: the proxy is down for a few seconds.
    public func restartKernel(config: String? = nil) {
        guard adminMode, state == .on, upgrade != .running, !busy else { return }
        upgrade = .running
        busy = true
        willStop?()
        Task {
            switch await selfUpdate(restart: true) {
            case .done: finishUpgrade(true)
            case .failed: finishUpgrade(false)
            case .password: finishUpgrade(await installWithPassword(config: config, restart: true, step: .restart))
            }
        }
    }

    private func finishUpgrade(_ ok: Bool) {
        if ok {
            upgrade = .done(build: env.bundledBuild ?? "")
        } else if let failure {
            upgrade = .failed(failure.text)
        } else {
            // The password prompt was dismissed: as before.
            upgrade = nil
        }
    }

    /// `rivulet service uninstall` behind the administrator prompt, then `next` when it went
    /// through. Busy until it ends, which takes as long as open connections need to.
    func uninstallWithPassword(_ step: ServiceFailure.Step = .stop, then next: (() -> Void)? = nil) {
        guard let kernel = env.bundledKernel else { return }
        busy = true
        willStop?()
        failure = nil
        Task {
            let result = await admin.run(Self.json("\(Self.quote(kernel)) service uninstall"), to: step.purpose)
            busy = false
            refresh()
            switch result {
            case .success:
                message = nil
                next?()
            case .failure(let e): fail(step, e)
            }
        }
    }

    // MARK: The configuration

    /// Where the service's first configuration comes from.
    public enum ConfigSource: Equatable, Sendable {
        /// The user's existing configuration directory, copied whole (local rule sets and
        /// other files next to it come along).
        case directory(String)
        /// One file.
        case file(String)
        /// The example in the bundle.
        case example(String)
    }

    /// The command that puts a configuration in the system directory. The directory and every
    /// directory under it stay `root:wheel 0755`: the root kernel follows a linked config path
    /// when it rewrites the file, so nobody but root may create entries there. The regular
    /// files belong to the user, so an editor that saves in place can change them. The user's
    /// files are read with the user's own rights (`sudo -u`), so a hard link to a file only
    /// root can read is not copied; links are not copied either; nothing there is overwritten.
    /// Copied files keep their modes; a single file or the example is `0600` (it holds secrets).
    func setUpCommand(_ source: ConfigSource) -> String {
        let dir = Self.quote(ServiceEnvironment.systemConfigDir)
        let dest = Self.quote(ServiceEnvironment.systemConfig)
        let user = Self.quote(env.userName)
        // No link is left in the tree before root takes it over: a symbolic link, or a hard
        // link (more than one name) to a file elsewhere that the last step would hand over.
        let unlink = "find \(dir) \\( -type l -o \\( -type f -links +1 \\) \\) -delete"
        let prepare = "mkdir -p \(dir) && \(unlink) && chown -R root:wheel \(dir)"
        let copy: String
        switch source {
        case .directory(let d):
            // bsdtar refuses `..` and extracting through links by default; -k keeps what is there.
            copy = "sudo -u \(user) /usr/bin/tar -C \(Self.quote(d)) -cf - . | /usr/bin/tar -C \(dir) -xkf - && \(unlink)"
        case .file(let f):
            copy = "[ ! -e \(dest) ] && [ ! -L \(dest) ] && sudo -u \(user) /bin/cat \(Self.quote(f)) > \(dest) && chmod 0600 \(dest)"
        case .example(let e):
            copy = "[ ! -e \(dest) ] && [ ! -L \(dest) ] && /bin/cat \(Self.quote(e)) > \(dest) && chmod 0600 \(dest)"
        }
        let own = "find \(dir) -type d -exec chown root:wheel {} + -exec chmod 0755 {} + && find \(dir) -type f -links 1 -exec chown \(user):staff {} + -exec chmod u+rw {} +"
        return "\(prepare) && \(copy) && \(own)"
    }

    /// Copies a configuration into the system directory and installs the service, both behind
    /// one administrator prompt: a dismissed prompt leaves nothing behind. The kernel checks the
    /// copied file before it installs anything. With a configuration already in place, only
    /// checks it and turns the service on.
    ///
    /// `name` is what the configuration is called, and one that cannot be is left out.
    /// `download` is a file with what was downloaded to make the configuration, which the
    /// service then does not download again.
    ///
    /// Answers whether the configuration is in place and fit to run; the service itself may
    /// still have failed to start (`failure`).
    @discardableResult
    public func setUpConfig(_ source: ConfigSource, name: String? = nil, download: String? = nil) async -> Bool {
        failure = nil
        if let unsafe = env.unsafeConfigAncestor() {
            message = L("%@ 不归 root 或他人可写，不能放配置（Intel Mac 的 Homebrew 常这样）", unsafe)
            return false
        }
        var installFailure: ServiceError?
        var together = false
        if !env.systemConfigExists() {
            var command = setUpCommand(source)
            if adminMode, !registeredByApp, let kernel = env.bundledKernel {
                together = true
                command += " && " + Self.installCommand(
                    kernel: kernel, config: ServiceEnvironment.systemConfig, deviceSettings: env.deviceSettings(), name: name, download: download)
            }
            busy = true
            let result = await admin.run(command, to: ServiceFailure.Step.setUpConfig.purpose)
            busy = false
            if case .failure(let e) = result {
                guard together, env.systemConfigExists() else {
                    fail(.setUpConfig, e)
                    return false
                }
                installFailure = e
            }
        }
        if !together || installFailure != nil, let problem = configProblem() {
            message = problem
            return false
        }
        needsConfig = false
        message = nil
        if together {
            if let installFailure { fail(.install, installFailure) } else { installed(.install) }
            refresh()
            return true
        }
        // The first install names the configuration and this user's device settings: the
        // password prompt is not sudo, so the kernel cannot find the user's directories.
        firstInstall = (ServiceEnvironment.systemConfig, env.deviceSettings())
        start()
        firstInstall = nil
        return true
    }

    /// Why the configuration in place cannot run, in the user's words. The kernel only checks
    /// the current layout; a legacy file is converted in place when the service starts, so here
    /// it only has to convert.
    private func configProblem() -> String? {
        let config = ServiceEnvironment.systemConfig
        if env.isLegacy(config) { return env.convert(config).map { L("旧格式配置转换失败：%@", Self.explainCheck($0)) } }
        return env.check(config).map { L("配置检查失败：%@", Self.explainCheck($0)) }
    }

    /// The first existing directory on the way to `path` (the path itself included) that is a
    /// link, not owned by root, or writable by group or others; nil when all are safe. Anyone
    /// who could replace one of them could point the root kernel's config rewrites anywhere.
    /// Directories that do not exist yet are made by root and are fine.
    public nonisolated static func unsafeAncestor(of path: String, attributes: (String) -> [FileAttributeKey: Any]? = {
        try? FileManager.default.attributesOfItem(atPath: $0)
    }) -> String? {
        var current = ""
        for part in path.split(separator: "/") {
            current += "/" + part
            guard let attrs = attributes(current) else { break }
            let type = attrs[.type] as? FileAttributeType
            let owner = (attrs[.ownerAccountID] as? NSNumber)?.intValue
            let mode = (attrs[.posixPermissions] as? NSNumber)?.intValue ?? 0o777
            if type != .typeDirectory || owner != 0 || mode & 0o022 != 0 {
                return current
            }
        }
        return nil
    }

    /// The kernel's check in the user's words where it can: a file the configuration uses by
    /// a relative path that was not copied along; the configuration's own path left out.
    static func explainCheck(_ output: String, dir: String = ServiceEnvironment.systemConfigDir) -> String {
        var lines: [String] = []
        for raw in output.split(separator: "\n").map(String.init) {
            var line = raw
            if line.hasPrefix("rivulet: ") { line.removeFirst("rivulet: ".count) }
            if line.hasPrefix(ServiceEnvironment.systemConfig + ": ") { line.removeFirst(ServiceEnvironment.systemConfig.count + 2) }
            if line.hasPrefix(ServiceEnvironment.systemConfig + ":") { line.removeFirst(ServiceEnvironment.systemConfig.count + 1) }
            if let r = line.range(of: #"(?:rule set '([^']+)': )?(/[^:]+): No such file or directory.*"#, options: .regularExpression) {
                let match = String(line[r])
                let set = match.range(of: #"rule set '([^']+)'"#, options: .regularExpression).map { String(match[$0]).dropFirst(10).dropLast() }
                var file = match.range(of: #"(/[^:]+): No such"#, options: .regularExpression).map { String(match[$0]).replacingOccurrences(of: ": No such", with: "") } ?? ""
                if file.hasPrefix(dir + "/") { file = "./" + file.dropFirst(dir.count + 1).replacingOccurrences(of: "./", with: "") }
                lines.append(L("缺少%@文件 %@（%@）", set.map { L("规则集 %@ 的", $0) } ?? "", file, dir))
                continue
            }
            if !line.hasSuffix("is invalid") && !line.contains(" is invalid (") { lines.append(line) }
        }
        return lines.isEmpty ? output : lines.joined(separator: "\n")
    }

    static func quote(_ path: String) -> String {
        "'" + path.replacingOccurrences(of: "'", with: "'\\''") + "'"
    }

    /// A `rivulet service` command that reports a failure as JSON (`--json`, the reason code
    /// and its params) on standard error, which the password prompt passes back.
    static func json(_ command: String) -> String {
        "\(command) --json"
    }
}

/// `SMAppService.daemon` for the bundle's launchd job.
@MainActor
public final class SystemDaemonRegistry: DaemonRegistry {
    public nonisolated static let plistName = "dev.rivulet.Rivulet.daemon.plist"
    private let service = SMAppService.daemon(plistName: plistName)

    public init() {}

    public var status: DaemonStatus {
        switch service.status {
        case .enabled: .enabled
        case .requiresApproval: .requiresApproval
        case .notFound: .notFound
        default: .notRegistered
        }
    }

    public func register() throws { try service.register() }
    public func unregister() async throws { try await service.unregister() }
    public func openApprovalSettings() { SMAppService.openSystemSettingsLoginItems() }
}

/// `do shell script … with administrator privileges`: the system's own password prompt. The
/// script runs on a queue of its own: it holds its thread until the command ends.
@MainActor
public struct AppleScriptAdmin: AdminRunner {
    private static let queue = DispatchQueue(label: "dev.rivulet.admin", qos: .userInitiated)

    public init() {}

    public func run(_ command: String, to purpose: String) async -> Result<Void, ServiceError> {
        let front = NSRunningApplication.current.isActive
        let result = await withCheckedContinuation { done in
            Self.queue.async { done.resume(returning: Self.execute(Self.script(command, to: purpose))) }
        }
        // The prompt belongs to the system, which leaves another app in front once it goes.
        if front, !NSRunningApplication.current.isActive { NSApp?.activate(ignoringOtherApps: true) }
        return result
    }

    nonisolated static func script(_ command: String, to purpose: String) -> String {
        func quote(_ s: String) -> String {
            "\"" + s.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "\"", with: "\\\"") + "\""
        }
        return "do shell script \(quote(command)) with prompt \(quote(purpose + L("。"))) with administrator privileges"
    }

    private nonisolated static func execute(_ source: String) -> Result<Void, ServiceError> {
        let script = NSAppleScript(source: source)
        var error: NSDictionary?
        script?.executeAndReturnError(&error)
        if let error {
            // -128: the user cancelled the password prompt.
            let cancelled = (error[NSAppleScript.errorNumber] as? Int) == -128
            return .failure(ServiceError((error[NSAppleScript.errorMessage] as? String) ?? "\(error)", cancelled: cancelled))
        }
        return .success(())
    }
}
/// Opening at login, through `SMAppService.mainApp`.
@MainActor
public enum LoginItem {
    public enum Signing: Equatable {
        case notBundled
        case unsigned
        case adHoc
        case signed(team: String)
    }

    public static var signing: Signing {
        guard Bundle.main.bundleURL.pathExtension == "app" else { return .notBundled }
        var code: SecCode?
        var staticCode: SecStaticCode?
        var info: CFDictionary?
        guard SecCodeCopySelf([], &code) == errSecSuccess, let code,
            SecCodeCopyStaticCode(code, [], &staticCode) == errSecSuccess, let staticCode,
            SecCodeCopySigningInformation(staticCode, SecCSFlags(rawValue: kSecCSSigningInformation), &info)
                == errSecSuccess,
            let dict = info as? [String: Any]
        else { return .unsigned }
        let flags = (dict[kSecCodeInfoFlags as String] as? NSNumber)?.uint32Value ?? 0
        if flags & SecCodeSignatureFlags.adhoc.rawValue != 0 { return .adHoc }
        guard let team = dict[kSecCodeInfoTeamIdentifier as String] as? String else { return .unsigned }
        return .signed(team: team)
    }

    /// Registration and approval are reported by the system, independently of
    /// the signature used to install the kernel service.
    public struct State {
        public let enabled: Bool
        public let warning: String?

        init(_ status: SMAppService.Status) {
            enabled = status == .enabled
            warning = status == .requiresApproval ? L("等待批准：系统设置 › 通用 › 登录项与扩展") : nil
        }
    }

    public static var state: State { State(SMAppService.mainApp.status) }
    public static func openSettings() { SMAppService.openSystemSettingsLoginItems() }

    /// Turns it on without a word: what the user did not ask for has no failure to report.
    static func turnOn() {
        if canTurnOn(SMAppService.mainApp.status) { try? SMAppService.mainApp.register() }
    }

    /// Takes it back with the app: the system would list one that is gone for good.
    public static func forget() async { try? await SMAppService.mainApp.unregister() }

    /// An app that never asked is one the system has no record of, `notFound`; one waiting
    /// for approval was turned down in the system's settings and stays so.
    static func canTurnOn(_ status: SMAppService.Status) -> Bool {
        switch status {
        case .notRegistered, .notFound: true
        default: false
        }
    }

    /// Turns it on or off; the error message explains a refusal.
    public static func set(_ on: Bool) -> String? {
        do {
            if on { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
            if on, state.warning != nil { openSettings() }
            return nil
        } catch {
            return L("%@失败：%@", on ? L("打开") : L("关闭"), error.localizedDescription)
        }
    }
}
#endif
