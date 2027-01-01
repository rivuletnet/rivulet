import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@MainActor
final class FakeRegistry: DaemonRegistry {
    var status: DaemonStatus = .notRegistered
    var afterRegister: DaemonStatus = .enabled
    var calls: [String] = []
    var failRegister = false

    func register() throws {
        calls.append("register")
        if failRegister { throw ServiceError("denied") }
        status = afterRegister
    }

    func unregister() async throws {
        calls.append("unregister")
        status = .notRegistered
    }

    func openApprovalSettings() { calls.append("settings") }
}

@MainActor
final class FakeAdmin: AdminRunner {
    var commands: [String] = []
    var purposes: [String] = []
    var result: Result<Void, ServiceError> = .success(())
    var onRun: (() -> Void)?
    /// The command takes until this is off, as one that waits for open connections does.
    var held = false

    func run(_ command: String, to purpose: String) async -> Result<Void, ServiceError> {
        commands.append(command)
        purposes.append(purpose)
        while held { try? await Task.sleep(for: .milliseconds(5)) }
        onRun?()
        return result
    }
}

final class Flag: @unchecked Sendable {
    var value: Bool
    init(_ v: Bool) { value = v }
}

@MainActor
func env(kernel: String? = "/Applications/Rivulet.app/Contents/Helpers/rivulet", build: String? = "0.0.0+aaa", cli: Flag = Flag(false), signing: String? = nil) -> ServiceEnvironment {
    var e = ServiceEnvironment(bundledKernel: kernel, bundledBuild: build, cliServiceInstalled: { cli.value }, signingProblem: signing)
    // These tests are about the SMAppService path; the admin path has tests of its own.
    e.useSMAppService = true
    e.wanted = { false }
    e.setWanted = { _ in }
    return e
}

@MainActor @Suite struct ServiceTests {
    /// Only what is under the app's own name.
    @Test func theAppsRecordsAreItsOwn() {
        let library = URL(filePath: "/Users/a/Library")
        for place in AppRecords.places(library: library, id: "dev.rivulet.Rivulet") {
            #expect(place.path.hasPrefix("/Users/a/Library/") && place.lastPathComponent.contains("ivulet"))
        }
    }

    @Test func statesFollowTheBundleAndLaunchd() {
        let r = FakeRegistry()
        #expect(ServiceController(registry: r, admin: FakeAdmin(), env: env(kernel: nil)).state == .unavailable)
        #expect(ServiceController(registry: r, admin: FakeAdmin(), env: env()).state == .off)
        r.status = .requiresApproval
        #expect(ServiceController(registry: r, admin: FakeAdmin(), env: env()).state == .awaitingApproval)
        r.status = .enabled
        let on = ServiceController(registry: r, admin: FakeAdmin(), env: env())
        #expect(on.state == .on && on.switchable)
        let cli = ServiceController(registry: r, admin: FakeAdmin(), env: env(cli: Flag(true)))
        #expect(cli.state == .commandLine && !cli.switchable)
    }

    @Test func switchingOnRegistersAndAsksForApproval() {
        let r = FakeRegistry()
        r.afterRegister = .requiresApproval
        let s = ServiceController(registry: r, admin: FakeAdmin(), env: env())
        s.set(true)
        #expect(r.calls == ["register", "settings"])
        #expect(s.state == .awaitingApproval)
        #expect(s.message?.contains("登录项与扩展") == true)
    }

    @Test func anAdHocBuildInstallsWithThePasswordInsteadOfRegistering() async {
        let r = FakeRegistry()
        let admin = FakeAdmin()
        let s = ServiceController(registry: r, admin: admin, env: env(signing: "临时签名"))
        s.set(true)
        #expect(await until { !s.busy })
        #expect(r.calls.isEmpty)
        #expect(admin.commands == ["'/Applications/Rivulet.app/Contents/Helpers/rivulet' service install --allow-console-user --json"])
    }

    @Test func switchingOffUnregistersAndWarnsTheStore() async {
        let r = FakeRegistry()
        r.status = .enabled
        let s = ServiceController(registry: r, admin: FakeAdmin(), env: env())
        var warned = false
        s.willStop = { warned = true }
        s.set(false)
        #expect(warned)
        #expect(await until { s.state == .off && !s.busy })
        #expect(r.calls == ["unregister"])
    }

    @Test func takesOverACommandLineService() async {
        let r = FakeRegistry()
        let cli = Flag(true)
        let admin = FakeAdmin()
        admin.onRun = { cli.value = false }
        let s = ServiceController(registry: r, admin: admin, env: env(kernel: "/Apps/It's Rivulet.app/Contents/Helpers/rivulet", cli: cli))
        s.takeOver()
        #expect(await until { !s.busy })
        #expect(admin.commands == ["'/Apps/It'\\''s Rivulet.app/Contents/Helpers/rivulet' service uninstall --json"])
        #expect(r.calls == ["register"])
        #expect(s.state == .on)
        // Cancelled at the password prompt: nothing else happens.
        let cli2 = Flag(true)
        let admin2 = FakeAdmin()
        admin2.result = .failure(ServiceError("User canceled.", cancelled: true))
        let r2 = FakeRegistry()
        let s2 = ServiceController(registry: r2, admin: admin2, env: env(cli: cli2))
        s2.takeOver()
        #expect(await until { !s2.busy })
        #expect(r2.calls.isEmpty && s2.state == .commandLine)
        #expect(s2.note == nil)
    }

    @Test func restartsAnOlderKernelOnce() async {
        let r = FakeRegistry()
        r.status = .enabled
        let s = ServiceController(registry: r, admin: FakeAdmin(), env: env(build: "0.0.0+new"))
        s.kernelReported(build: "0.0.0+new")
        #expect(r.calls.isEmpty)
        s.kernelReported(build: "0.0.0+old")
        #expect(await until { r.calls == ["unregister", "register"] && !s.busy })
        #expect(s.message?.contains("0.0.0+new") == true)
        // Still the old one after the restart: say so, do not loop.
        s.kernelReported(build: "0.0.0+old")
        #expect(r.calls.count == 2)
        #expect(s.message?.contains("仍是旧版本") == true)
    }

    @Test func aStopOnPurposeIsNoOutage() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.disconnectGrace = .milliseconds(300)
        var alerts: [Alert] = []
        store.onAlert = { if case .disconnected = $0 { alerts.append($0) } }
        store.start()
        #expect(await until { store.status.isOpen })
        store.expectStop()
        kernel.send(.status(.retrying(reason: "gone")))
        try #require(await until { !store.status.isOpen })
        try? await Task.sleep(for: .milliseconds(600))
        #expect(alerts.isEmpty)
        #expect(StatusText.line(store) == "已停止")
        // Back again: a later outage alerts as usual.
        kernel.send(.status(.open))
        #expect(await until { !store.stoppedOnPurpose })
    }
}

@Suite struct DaemonPlistTests {
    /// The launchd job in Support/ is what SMAppService registers and what
    /// `rivulet service install` looks for.
    @Test func runsTheBundledSupervisorForTheConsoleUser() throws {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().appending(path: "Support/dev.rivulet.Rivulet.daemon.plist")
        let plist = try #require(try PropertyListSerialization.propertyList(from: Data(contentsOf: url), format: nil) as? [String: Any])
        #expect(plist["Label"] as? String == "dev.rivulet.Rivulet.daemon")
        #expect(SystemDaemonRegistry.plistName == "dev.rivulet.Rivulet.daemon.plist")
        let environment = try #require(plist["EnvironmentVariables"] as? [String: String])
        #expect(environment["MallocSpaceEfficient"] == "1")
        #expect(plist["BundleProgram"] as? String == "Contents/Helpers/rivulet")
        let args = try #require(plist["ProgramArguments"] as? [String])
        #expect(args.contains("supervise") && args.last == "--allow-console-user")
        #expect(args.contains("/var/run/rivulet"))
        #expect(plist["KeepAlive"] as? Bool == true && plist["RunAtLoad"] as? Bool == true)
        // The kernel's own check for the app's service uses the same label.
        let service = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().appending(path: "../../crates/cli/src/service.rs")
        #expect(try String(contentsOf: service, encoding: .utf8).contains("APP_LABEL: &str = \"dev.rivulet.Rivulet.daemon\""))
    }
}

@MainActor @Suite struct UnavailableWordingTests {
    @Test func noKernelIsSaidOnlyWhenThereIsNone() {
        let r = FakeRegistry()
        r.status = .notFound
        let with = ServiceController(registry: r, admin: FakeAdmin(), env: env())
        #expect(with.state == .off && with.unavailableReason.isEmpty && !with.help.contains("未带内核"))
        let without = ServiceController(registry: r, admin: FakeAdmin(), env: env(kernel: nil))
        #expect(without.state == .unavailable && without.help.contains("未带内核"))
        var dev = env(kernel: nil)
        dev.inBundle = false
        let fromSwiftRun = ServiceController(registry: r, admin: FakeAdmin(), env: dev)
        #expect(fromSwiftRun.help.contains("swift run") && !fromSwiftRun.help.contains("未带内核"))
        let store = KernelStore(connection: SampleKernel())
        store.service = fromSwiftRun
        #expect(KernelControl.unavailableReason(store) == "不是从 Rivulet.app 运行的")
    }
}

@MainActor @Suite struct AdminPathTests {
    func adminEnv(cli: Flag, registered: Bool = false) -> ServiceEnvironment {
        var e = ServiceEnvironment(
            bundledKernel: "/A/Rivulet.app/Contents/Helpers/rivulet", bundledBuild: "0.0.0+b", cliServiceInstalled: { cli.value },
            signingProblem: nil)
        e.useSMAppService = false
        e.wanted = { false }
        e.setWanted = { _ in }
        return e
    }

    @Test func theAdminPathIsTheDefaultEvenWhenSigned() async {
        let r = FakeRegistry()
        // Left over from an earlier build that registered with SMAppService.
        r.status = .requiresApproval
        let admin = FakeAdmin()
        let cli = Flag(false)
        admin.onRun = { cli.value = true }
        let s = ServiceController(registry: r, admin: admin, env: adminEnv(cli: cli))
        #expect(s.adminMode && s.state == .off)
        s.set(true)
        #expect(await until { !s.busy && s.state == .on })
        #expect(r.calls == ["unregister"], "the old registration is cleared first")
        #expect(admin.commands == ["'/A/Rivulet.app/Contents/Helpers/rivulet' service install --allow-console-user --json"])
    }

    @Test func aCommandLineServiceIsTheAppsInAdminMode() {
        let s = ServiceController(registry: FakeRegistry(), admin: FakeAdmin(), env: adminEnv(cli: Flag(true)))
        #expect(s.state == .on && s.switchable)
    }

    @Test func aNewerBundledKernelIsInstalledInPlaceWhenAsked() async {
        let admin = FakeAdmin()
        let s = ServiceController(registry: FakeRegistry(), admin: admin, env: adminEnv(cli: Flag(true)))
        s.kernelReported(build: "0.0.0+a")
        #expect(s.kernelUpdate == "0.0.0+a" && admin.commands.isEmpty, "no password prompt at launch")
        s.updateKernel(config: "/usr/local/etc/rivulet/my config.jsonc")
        #expect(await until { !s.busy })
        #expect(admin.commands == [
            "'/A/Rivulet.app/Contents/Helpers/rivulet' service install --allow-console-user --config '/usr/local/etc/rivulet/my config.jsonc' --json"
        ])
        s.kernelReported(build: "0.0.0+b")
        #expect(s.kernelUpdate == nil && s.upgrade == .done(build: "0.0.0+b"))
    }

    /// A kernel older than the app answers `daemon.info` in a shape the app no longer reads;
    /// its build still comes through, so the update is offered.
    @Test func anOlderKernelWhoseInfoIsUnreadableIsOfferedTheUpdate() async {
        let s = ServiceController(registry: FakeRegistry(), admin: FakeAdmin(), env: adminEnv(cli: Flag(true)))
        let kernel = SampleKernel()
        kernel.respond(Methods.daemonInfo.name, with: KernelStore.KernelBuild(build: "0.0.0+a"))
        let store = KernelStore(connection: kernel)
        store.service = s
        await store.loadInfo()
        #expect(store.kernelBuild == "0.0.0+a" && s.kernelUpdate == "0.0.0+a")
    }

    /// The new kernel speaks another handover version: it is installed, but only a restart
    /// brings it in. The pane says so in a few words and offers the restart.
    @Test func anIncompatibleHandoverOffersARestart() async {
        let admin = FakeAdmin()
        admin.result = .failure(ServiceError(Self.handoverFailure))
        let s = ServiceController(registry: FakeRegistry(), admin: admin, env: adminEnv(cli: Flag(true)))
        s.kernelReported(build: "0.0.0+a")
        s.updateKernel(config: "/c.jsonc")
        #expect(await until { !s.busy && s.upgrade != .running })
        let failure = s.failure
        #expect(failure?.code == .serviceHandoverIncompatible)
        #expect(failure?.needsRestart == true)
        #expect(s.note == "交接版本不同 · 1 → 2" && s.message == nil)
        #expect(failure?.detail.hasPrefix("the upgrade failed") == true, "the kernel's words, for the tooltip")
        #expect(s.upgrade == .failed("交接版本不同 · 1 → 2"))
        #expect(s.kernelUpdate == "0.0.0+a", "still offered")

        admin.result = .success(())
        s.restartKernel(config: "/c.jsonc")
        #expect(await until { !s.busy && s.upgrade != .running })
        #expect(admin.commands.last == "'/A/Rivulet.app/Contents/Helpers/rivulet' service install --allow-console-user --config '/c.jsonc' --restart --json")
        #expect(s.failure == nil && s.note == nil && s.upgrade == .done(build: "0.0.0+b"))
    }

    /// Other update failures are no reason to restart, and say only that the update failed.
    @Test func otherUpdateFailuresAreAFewWords() async {
        let admin = FakeAdmin()
        admin.result = .failure(ServiceError("rivulet: cannot reach the service on /var/run/rivulet/control.sock: refused"))
        let s = ServiceController(registry: FakeRegistry(), admin: admin, env: adminEnv(cli: Flag(true)))
        s.kernelReported(build: "0.0.0+a")
        s.updateKernel()
        #expect(await until { !s.busy && s.upgrade != .running })
        #expect(s.note == "更新失败" && s.failure?.needsRestart == false)
        // A dismissed password prompt says nothing and leaves the update on offer.
        admin.result = .failure(ServiceError("User canceled.", cancelled: true))
        s.updateKernel()
        #expect(await until { !s.busy && s.upgrade != .running })
        #expect(s.note == nil && s.upgrade == nil && s.kernelUpdate == "0.0.0+a")
    }

    @Test func failuresAreReadFromTheReasonCode() {
        // Any coded failure takes the table's words.
        let invalid = #"{"error":{"code":-32602,"message":"config.jsonc: line 3: bad","reason_code":"rpc.invalid_config"}}"#
        #expect(ServiceFailure(step: .install, output: invalid).text == "配置无效")
        #expect(ServiceFailure(step: .install, output: invalid).detail == "config.jsonc: line 3: bad")
        let old = #"{"error":{"code":-32601,"message":"the running service cannot upgrade itself","reason_code":"service.upgrade_unsupported"}}"#
        #expect(ServiceFailure(step: .update, output: old).needsRestart)
        // Only an update is finished by a restart.
        #expect(!ServiceFailure(step: .install, output: Self.handoverFailure).needsRestart)
        // Output without JSON: the step's words, and the handover mismatch still known by its words.
        #expect(ServiceFailure(step: .restart, output: "sh: no such file").text == "重启失败")
        let legacy = ServiceFailure(step: .update, output: Self.legacyHandoverFailure)
        #expect(legacy.code == .serviceHandoverIncompatible && legacy.needsRestart)
        #expect(legacy.text == "交接版本不同 · 1 → 2" && legacy.detail.hasPrefix("the upgrade failed"))
        #expect(ServiceFailure(step: .update, output: "rivulet: the running service cannot upgrade itself (an older build)").needsRestart)
    }

    static let handoverFailure = PreviewAdmin.handoverFailure

    /// The same from a command line before `--json` reported failures.
    static let legacyHandoverFailure = """
        rivulet: the upgrade failed and the service goes on unchanged: the new executable (0.0.0+b) uses handover \
        version 2, this one (0.0.0+a) version 1: they cannot hand over to each other; restart instead
        """

    /// Accepting the update twice (a double click, a second prompt) runs it once.
    @Test func anAcceptedUpdateRunsOnce() async {
        let admin = FakeAdmin()
        let s = ServiceController(registry: FakeRegistry(), admin: admin, env: adminEnv(cli: Flag(true)))
        s.kernelReported(build: "0.0.0+a")
        s.updateKernel()
        s.updateKernel()
        #expect(await until { !s.busy && s.upgrade != .running })
        #expect(admin.commands.count == 1)
    }

    /// An installed service switches by standby, with no password; the kernel says which.
    func standbyService(_ admin: FakeAdmin, calls: @escaping (Bool) -> Void = { _ in }) -> ServiceController {
        let s = ServiceController(registry: FakeRegistry(), admin: admin, env: adminEnv(cli: Flag(true)))
        s.standbySetter = { on in calls(on); return on }
        return s
    }

    @Test func stoppingAnInstalledServicePutsItOnStandby() async {
        let admin = FakeAdmin()
        var asked: [Bool] = []
        let s = standbyService(admin) { asked.append($0) }
        #expect(s.isOn)
        s.set(false)
        #expect(await until { !s.busy })
        #expect(asked == [true] && s.standby && !s.isOn && s.state == .on)
        s.set(true)
        #expect(await until { !s.busy })
        #expect(asked == [true, false] && !s.standby && s.isOn)
        #expect(admin.commands.isEmpty, "no password either way")
    }

    @Test func aKernelWithoutStandbyIsUninstalledAsBefore() async {
        let admin = FakeAdmin()
        let s = ServiceController(registry: FakeRegistry(), admin: admin, env: adminEnv(cli: Flag(true)))
        s.standbySetter = { _ in throw RpcError(code: -32601, message: "Method not found") }
        s.set(false)
        #expect(await until { !admin.commands.isEmpty })
        #expect(admin.commands == ["'/A/Rivulet.app/Contents/Helpers/rivulet' service uninstall --json"])
    }

    @Test func aFailedStandbyIsAFewWords() async {
        let s = ServiceController(registry: FakeRegistry(), admin: FakeAdmin(), env: adminEnv(cli: Flag(true)))
        s.standbySetter = { _ in throw RpcError(code: -32603, message: "refused") }
        s.set(false)
        #expect(await until { !s.busy })
        #expect(s.note == "停止失败" && s.failure?.detail == "refused" && s.isOn)
    }

    /// 停止并退出 ends the app only once the kernel has stopped.
    @Test func stoppingBeforeQuittingWaitsAndSaysWhetherItStopped() async {
        let s = ServiceController(registry: FakeRegistry(), admin: FakeAdmin(), env: adminEnv(cli: Flag(true)))
        var stopped = false
        s.standbySetter = { on in
            try await Task.sleep(for: .milliseconds(120))
            stopped = true
            return on
        }
        #expect(await s.stopAndWait() && stopped)
        s.standbyReported(false)
        s.standbySetter = { _ in throw RpcError(code: -32603, message: "refused") }
        #expect(await !s.stopAndWait())
        #expect(s.note == "停止失败" && s.isOn)
    }

    /// Uninstalling waits for open connections: busy meanwhile, one command, the app goes on.
    @Test func uninstallingAsksForThePasswordOnceAndIsBusyUntilItEnds() async {
        let admin = FakeAdmin()
        let cli = Flag(true)
        admin.held = true
        admin.onRun = { cli.value = false }
        let s = ServiceController(registry: FakeRegistry(), admin: admin, env: adminEnv(cli: cli))
        async let gone = s.uninstall(deleting: false)
        #expect(await until { !admin.commands.isEmpty })
        #expect(await !s.uninstall(deleting: false))
        s.set(true)
        #expect(s.busy && s.uninstalling && !s.switchable && s.state == .on)
        admin.held = false
        #expect(await gone && !s.busy)
        #expect(admin.commands == ["'/A/Rivulet.app/Contents/Helpers/rivulet' service uninstall --json"] && s.state == .off)
        // Nothing of it is left in the system: no password for that.
        #expect(await s.uninstall(deleting: false) && admin.commands.count == 1)
        #expect(await s.uninstall(deleting: true))
        #expect(admin.commands.last == "'/A/Rivulet.app/Contents/Helpers/rivulet' service uninstall --purge --json && /bin/rm -rf '/usr/local/etc/rivulet'")
        admin.result = .failure(ServiceError("no"))
        #expect(await !s.uninstall(deleting: true) && s.failure?.step == .uninstall && !s.uninstalling)
    }

    /// The wait between attempts has grown while there was no kernel; a start ends it.
    @Test func aStartedServiceIsConnectedToAtOnce() async {
        let admin = FakeAdmin()
        let cli = Flag(false)
        admin.onRun = { cli.value = true }
        let s = ServiceController(registry: FakeRegistry(), admin: admin, env: adminEnv(cli: cli))
        var started = 0
        s.onStarted = { started += 1 }
        admin.result = .failure(ServiceError("User canceled.", cancelled: true))
        s.set(true)
        #expect(await until { !s.busy })
        #expect(started == 0)
        cli.value = false
        admin.result = .success(())
        s.set(true)
        #expect(await until { !s.busy })
        #expect(started == 1)
    }

    /// Installed again, the service keeps the standby it was uninstalled with: the start
    /// that installed it resumes it.
    @Test func aStartThatInstallsResumesAKernelOnStandby() async {
        let admin = FakeAdmin()
        let cli = Flag(false)
        admin.onRun = { cli.value = true }
        var asked: [Bool] = []
        let s = ServiceController(registry: FakeRegistry(), admin: admin, env: adminEnv(cli: cli))
        s.standbySetter = { on in asked.append(on); return on }
        s.set(true)
        #expect(await until { !s.busy && s.state == .on })
        s.standbyReported(true)
        #expect(await until { !s.busy && asked == [false] })
        #expect(!s.standby && s.isOn)
        // Later reports are the kernel's own state.
        s.standbyReported(true)
        #expect(asked == [false] && s.standby)
    }

    @Test func aTeamSignedKernelUpdatesItselfWithoutThePassword() async {
        let admin = FakeAdmin()
        var asked: [(String, Bool)] = []
        let s = standbyService(admin)
        s.updater = { binary, restart in asked.append((binary, restart)) }
        s.kernelReported(build: "0.0.0+a")
        s.updateKernel(config: "/c.jsonc")
        #expect(await until { !s.busy && s.upgrade != .running })
        #expect(asked.map(\.0) == ["/A/Rivulet.app/Contents/Helpers/rivulet"] && asked.map(\.1) == [false])
        #expect(admin.commands.isEmpty && s.upgrade == .done(build: "0.0.0+b"))
        s.restartKernel(config: "/c.jsonc")
        #expect(await until { !s.busy && s.upgrade != .running })
        #expect(asked.map(\.1) == [false, true] && admin.commands.isEmpty)
    }

    @Test func aReplacedAppBringsItsKernelAlongOnce() async {
        let admin = FakeAdmin()
        var asked = 0
        func service(carried: String?, error: RpcError? = nil) -> ServiceController {
            var e = adminEnv(cli: Flag(true))
            e.carried = { carried }
            let s = ServiceController(registry: FakeRegistry(), admin: admin, env: e)
            s.updater = { _, _ in
                asked += 1
                if let error { throw error }
            }
            return s
        }
        // The same app as before, or one never seen: the button is offered, nothing runs.
        for carried in ["0.0.0+b", nil] {
            let s = service(carried: carried)
            s.kernelReported(build: "0.0.0+a")
            #expect(s.kernelUpdate == "0.0.0+a" && s.upgrade == nil && asked == 0)
        }
        let s = service(carried: "0.0.0+a")
        s.kernelReported(build: "0.0.0+a")
        #expect(await until { !s.busy && s.upgrade != .running })
        #expect(asked == 1 && s.upgrade == .done(build: "0.0.0+b") && s.kernelUpdate == nil)
        s.kernelReported(build: "0.0.0+c")
        #expect(asked == 1 && s.kernelUpdate == "0.0.0+c", "a kernel swapped in later is left alone")
        // No password prompt out of nowhere: the button stays.
        let old = service(carried: "0.0.0+a", error: RpcError(code: -32601, message: "Method not found"))
        old.kernelReported(build: "0.0.0+a")
        #expect(await until { !old.busy })
        #expect(asked == 2 && old.kernelUpdate == "0.0.0+a" && old.upgrade == nil && admin.commands.isEmpty)
    }

    @Test func aKernelThatCannotUpdateItselfAsksForThePassword() async {
        for error in [
            RpcError(code: -32601, message: "Method not found"),
            RpcError(code: -32602, message: "not signed by the team", reasonCode: .serviceUpdateSignature),
            RpcError(code: -32602, message: "ad-hoc", reasonCode: .serviceUpdateUnsupported),
            RpcError(code: -32603, message: "kernel does not match the release", reasonCode: .servicePermissionDenied),
        ] {
            let admin = FakeAdmin()
            let s = standbyService(admin)
            s.updater = { _, _ in throw error }
            s.kernelReported(build: "0.0.0+a")
            s.updateKernel(config: "/c.jsonc")
            #expect(await until { !s.busy && s.upgrade != .running })
            #expect(admin.commands.count == 1 && s.upgrade == .done(build: "0.0.0+b"))
        }
        // Any other failure is shown, not worked around.
        let admin = FakeAdmin()
        let s = standbyService(admin)
        s.updater = { _, _ in throw RpcError(code: -32603, message: "disk full") }
        s.kernelReported(build: "0.0.0+a")
        s.updateKernel()
        #expect(await until { !s.busy && s.upgrade != .running })
        #expect(admin.commands.isEmpty && s.note == "更新失败")
    }
}

@MainActor @Suite struct SMAppServiceUpgradeTests {
    func controller(_ r: FakeRegistry) -> ServiceController {
        r.status = .enabled
        return ServiceController(registry: r, admin: FakeAdmin(), env: env(build: "0.0.0+b"))
    }

    @Test func aMismatchUpgradesInPlace() async {
        let r = FakeRegistry()
        let s = controller(r)
        var asked: [String] = []
        s.upgrader = { binary in
            asked.append(binary)
            return "0.0.0+b"
        }
        s.kernelReported(build: "0.0.0+a")
        #expect(s.upgrade == .running)
        // The reconnect during the upgrade reports the old build again: no second attempt.
        s.kernelReported(build: "0.0.0+a")
        #expect(await until { s.upgrade == .done(build: "0.0.0+b") })
        #expect(asked == ["/Applications/Rivulet.app/Contents/Helpers/rivulet"] && r.calls.isEmpty, "no restart")
    }

    /// The bundle named another build than its kernel carries (the case behind upgrades
    /// from a build to the same build): once an upgrade brought the bundled kernel, it
    /// reporting its build is no mismatch, and nothing upgrades again.
    @Test func anUpgradeIsNotRepeatedForTheBuildItBrought() async {
        let r = FakeRegistry()
        let s = controller(r)
        var asked = 0
        s.upgrader = { _ in
            asked += 1
            return "0.0.0+a"
        }
        s.kernelReported(build: "0.0.0+a")
        #expect(await until { s.upgrade == .done(build: "0.0.0+a") })
        s.kernelReported(build: "0.0.0+a")
        s.kernelReported(build: "0.0.0+a")
        #expect(asked == 1 && r.calls.isEmpty)
    }

    /// The bundled kernel's build is asked of the kernel itself.
    @Test func theBundledBuildComesFromTheKernel() throws {
        let dir = FileManager.default.temporaryDirectory.appending(path: "rivulet-build-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        func kernel(_ output: String) throws -> String {
            let file = dir.appending(path: UUID().uuidString)
            try "#!/bin/sh\necho '\(output)'\n".write(to: file, atomically: true, encoding: .utf8)
            try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: file.path)
            return file.path
        }
        #expect(ServiceEnvironment.kernelBuild(at: try kernel("rivulet 0.0.0+909b46955d1e")) == "0.0.0+909b46955d1e")
        #expect(ServiceEnvironment.kernelBuild(at: try kernel("rivulet 0.0.0+3f2a9c1b7e44.dirty")) == "0.0.0+3f2a9c1b7e44.dirty")
        // An older kernel prints its version alone: the bundle's word stands then.
        #expect(ServiceEnvironment.kernelBuild(at: try kernel("rivulet 0.0.0")) == nil)
        #expect(ServiceEnvironment.kernelBuild(at: dir.appending(path: "missing").path) == nil)
    }

    @Test func anOldKernelOrAnotherHandoverVersionRestartsInstead() async {
        for error in [
            RpcError(code: -32601, message: "Method not found"),
            RpcError(code: -32603, message: "the new executable (x) uses handover version 2, this one (y) version 1: they cannot hand over"),
        ] {
            let r = FakeRegistry()
            let s = controller(r)
            s.upgrader = { _ in throw error }
            s.kernelReported(build: "0.0.0+a")
            #expect(await until { r.calls == ["unregister", "register"] }, "\(error.message)")
        }
    }

    @Test func otherFailuresAreShownNotWorkedAround() async {
        let r = FakeRegistry()
        let s = controller(r)
        s.upgrader = { _ in
            throw RpcError(code: -32603, message: "/Applications/Rivulet.app/Contents/Helpers/rivulet belongs to another user")
        }
        s.kernelReported(build: "0.0.0+a")
        #expect(await until { if case .failed? = s.upgrade { true } else { false } })
        #expect(r.calls.isEmpty && s.message?.contains("belongs to another user") == true)
    }
}

@MainActor @Suite struct ApprovalTests {
    @Test func approvalGrantedLaterStartsTheServiceWithoutAnotherToggle() {
        let r = FakeRegistry()
        r.afterRegister = .requiresApproval
        let wanted = Flag(false)
        var e = env()
        e.wanted = { wanted.value }
        e.setWanted = { wanted.value = $0 }
        let s = ServiceController(registry: r, admin: FakeAdmin(), env: e)
        s.set(true)
        #expect(s.state == .awaitingApproval && wanted.value)
        // The user allows Rivulet in System Settings and comes back to the app.
        r.status = .enabled
        s.reconcile()
        #expect(s.state == .on && s.message == nil && s.startedAt != nil)
    }

    @Test func aServiceLeftDisabledIsRegisteredAgain() {
        let r = FakeRegistry()
        let wanted = Flag(true)
        var e = env()
        e.wanted = { wanted.value }
        e.setWanted = { wanted.value = $0 }
        // Allowed, but launchd reports it as not registered (BTM: disabled, allowed).
        r.status = .notRegistered
        let s = ServiceController(registry: r, admin: FakeAdmin(), env: e)
        #expect(s.state == .off)
        s.reconcile()
        #expect(r.calls == ["register"] && s.state == .on)
        // Turned off on purpose: it stays off.
        s.set(false)
        let before = r.calls.count
        s.reconcile()
        #expect(!wanted.value && r.calls.count == before)
    }
}
