import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

@MainActor @Suite struct FirstRunTests {
    @Test func appUsesStdinAndReadsAFullProfileBiggerThanAPipe() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: dir) }
        let script = dir.appendingPathComponent("helper")
        let url = "https://example.invalid/nodes?token=sample"
        let preview = try JSONEncoder().encode(SampleKernel.importPreview)
        let content = "// " + String(repeating: "a", count: 150_000) + "\n{}\n"
        let config = try JSONEncoder().encode(content)
        let json = """
            {"config_text":\(String(decoding: config, as: UTF8.self)),"preview":\(String(decoding: preview, as: UTF8.self)),"nodes_only":true}
            """
        try json.write(to: dir.appendingPathComponent("answer"), atomically: true, encoding: .utf8)
        try """
            #!/bin/sh
            [ "$*" = "config import --first-profile --json -" ] || exit 1
            /bin/cat > "$0.request"
            /bin/cat "${0%/*}/answer"
            """
            .write(to: script, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: script.path)
        let profile = try await FirstProfile.read(.text(url), kernel: script.path)
        let request = try JSONDecoder().decode(ConfigImportInput.self, from: Data(contentsOf: script.appendingPathExtension("request")))
        #expect(request.url == url && request.text == nil)
        #expect(profile.configText == content)
        #expect(profile.nodesOnly)
        #expect(profile.preview == SampleKernel.importPreview)
        try """
            #!/bin/sh
            /bin/cat >/dev/null
            echo '{"error":{"code":-32602,"message":"sample secret","reason_code":"import.web_page","params":{}}}' >&2
            exit 1
            """.write(to: script, atomically: false, encoding: .utf8)
        do {
            _ = try await FirstProfile.read(.text(url), kernel: script.path)
            Issue.record("A refusal must not create a profile")
        } catch FirstProfile.Failure.said(let words) {
            #expect(words == TextTable.text(.reason, "import.web_page"))
        }
    }

    @Test func privateCopyIsRemovedEvenWhenAuthorizationIsCancelled() async throws {
        var value = FirstProfile(configText: "// preserved\n{}\n", preview: SampleKernel.importPreview, nodesOnly: false)
        value.download = "{}"
        var scratch = ""
        do {
            try await value.withFiles { path, download in
                scratch = path
                for file in [path, try #require(download)] {
                    let attrs = try FileManager.default.attributesOfItem(atPath: file)
                    #expect(attrs[.posixPermissions] as? Int == 0o600)
                }
                #expect(try String(contentsOfFile: path, encoding: .utf8) == value.configText)
                throw CancellationError()
            }
        } catch is CancellationError {}
        #expect(!scratch.isEmpty && !FileManager.default.fileExists(atPath: scratch))
    }

    @Test func existingUsersBypassSetupAndNewUsersCanResumeAfterRejection() async throws {
        let config = Flag(false)
        let admin = FakeAdmin()
        admin.result = .failure(ServiceError("cancelled", cancelled: true))
        let service = ServiceController(registry: FakeRegistry(), admin: admin, env: ConfigSetupTests().environment(config: config, signing: "ad hoc"))
        let guide = service.firstRun
        #expect(!guide.show(fresh: false))
        #expect(guide.show(fresh: true))
        guide.later()
        #expect(!guide.show(fresh: true))
        guide.resume()
        #expect(guide.show(fresh: true))
        var profile = FirstProfile(configText: "// sample secret\n{}", preview: SampleKernel.importPreview, nodesOnly: false)
        profile.download = "secret"
        guide.review(profile, from: .text("https://example.invalid/?token=secret"))
        #expect(admin.commands.isEmpty)
        guide.install(service)
        #expect(await until { guide.error != nil })
        #expect(guide.step == .review && !service.hasConfig && guide.profile != nil)
        // Leaving for the home page and coming back finds the same step.
        guide.later()
        #expect(guide.step == .later && !guide.show(fresh: true))
        guide.resume()
        #expect(guide.step == .review && guide.profile != nil)
        // The service gets what was downloaded, by the name of a file.
        #expect(!admin.commands[0].contains("secret") && admin.commands[0].contains("/download.json'"))
        admin.result = .success(())
        admin.onRun = { config.value = true }
        guide.install(service)
        #expect(await until { guide.step == .confirm })
        #expect(guide.step == .confirm && service.hasConfig && guide.profile == nil && guide.source == nil)
        #expect(guide.show(fresh: false))
        guide.leave(.finished)
        #expect(!guide.show(fresh: false))
    }

    /// The proxy starts with the Mac, so what shows it does too; not before it is installed.
    @Test func settingUpOpensTheAppAtLogin() async {
        let config = Flag(false), opens = Flag(false)
        var env = ConfigSetupTests().environment(config: config, signing: "ad hoc")
        env.openAtLogin = { opens.value = true }
        let admin = FakeAdmin()
        admin.result = .failure(ServiceError("cancelled", cancelled: true))
        let service = ServiceController(registry: FakeRegistry(), admin: admin, env: env)
        let guide = service.firstRun
        guide.review(SampleKernel.firstProfile, from: .text("test"))
        guide.install(service)
        #expect(await until { guide.error != nil })
        #expect(!opens.value)
        admin.result = .success(())
        admin.onRun = { config.value = true }
        guide.install(service)
        #expect(await until { guide.step == .confirm })
        #expect(opens.value)
        #expect(admin.purposes.last == "安装系统服务，代理由它运行")
    }

    /// Installed again over the configuration it left, it needs no setting up.
    @Test func installingAgainOpensTheAppAtLogin() async {
        let opens = Flag(false)
        var env = ConfigSetupTests().environment(config: Flag(true), signing: "ad hoc")
        env.openAtLogin = { opens.value = true }
        let admin = FakeAdmin()
        admin.result = .failure(ServiceError("cancelled", cancelled: true))
        let service = ServiceController(registry: FakeRegistry(), admin: admin, env: env)
        service.start()
        #expect(await until { admin.commands.count == 1 && !service.busy })
        #expect(!opens.value)
        admin.result = .success(())
        service.start()
        #expect(await until { opens.value })
    }

    @Test func onlyALoginItemAwaitingApprovalNeedsAttention() {
        let enabled = LoginItem.State(.enabled)
        #expect(enabled.enabled && enabled.warning == nil)
        let pending = LoginItem.State(.requiresApproval)
        #expect(!pending.enabled && pending.warning != nil)
        #expect(LoginItem.State(.notRegistered).warning == nil && LoginItem.State(.notFound).warning == nil)
    }

    /// A copy just installed is unknown to the system, not merely off.
    @Test func openingAtLoginIsForAnAppTheSystemDoesNotKnow() {
        #expect(LoginItem.canTurnOn(.notFound) && LoginItem.canTurnOn(.notRegistered))
        #expect(!LoginItem.canTurnOn(.enabled) && !LoginItem.canTurnOn(.requiresApproval))
    }

    /// Only a running kernel can pair, so the example starts it and the code is asked for after.
    @Test func followingAnotherComputerAsksForItsCodeOnceTheKernelRuns() async {
        let config = Flag(false)
        let admin = FakeAdmin()
        let service = ServiceController(registry: FakeRegistry(), admin: admin, env: ConfigSetupTests().environment(config: config))
        let guide = service.firstRun
        guide.follow(service)
        #expect(guide.step == .review && guide.following)
        guide.leave(.input)
        #expect(!guide.following, "going back forgets it")
        guide.follow(service)
        admin.onRun = { config.value = true }
        guide.install(service)
        #expect(await until { guide.step == .confirm })
        #expect(admin.commands[0].contains("ex.jsonc"))
        #expect(guide.takeFollowing() && !guide.takeFollowing())
    }

    /// The page stays usable behind the password prompt.
    @Test func leavingWhileThePromptIsUpNeitherLosesNorRepeatsTheInstall() async {
        let config = Flag(false)
        let admin = FakeAdmin()
        admin.held = true
        admin.result = .failure(ServiceError("cancelled", cancelled: true))
        let service = ServiceController(registry: FakeRegistry(), admin: admin, env: ConfigSetupTests().environment(config: config))
        let guide = service.firstRun
        guide.review(SampleKernel.firstProfile, from: .text("test"))
        guide.install(service)
        guide.install(service)
        #expect(await until { service.busy })
        guide.leave(.input)
        admin.held = false
        #expect(await until { !service.busy })
        #expect(admin.commands.count == 1 && guide.step == .input && guide.error == nil, "cancelled: nothing to say there")
        guide.review(SampleKernel.firstProfile, from: .text("test"))
        admin.held = true
        admin.result = .success(())
        admin.onRun = { config.value = true }
        #expect(await until {
            guide.install(service)
            return service.busy
        })
        guide.leave(.input)
        admin.held = false
        #expect(await until { guide.step == .confirm && guide.pending })
        #expect(admin.commands.count == 2)
    }

    @Test func actualCaptureMustAgreeWithTheChosenMode() {
        let tun = SampleKernel.capture(desired: SampleKernel.tunOnly)
        #expect(FirstRun.Mode.tun.matches(tun))
        #expect(!FirstRun.Mode.manual.matches(tun))
        #expect(!FirstRun.Mode.proxy.matches(tun))
        let missing = SampleKernel.capture(desired: SampleKernel.tunOnly, actual: CaptureActual(systemProxy: false, tun: false))
        #expect(!FirstRun.Mode.tun.matches(missing))
        #expect(!FirstRun.Mode.manual.matches(missing))
        #expect(!FirstRun.Mode.manual.matches(nil))
    }

    @Test(arguments: [true, false])
    func launchChoiceSurvivesLeavingHomeButNeverOverrulesLaterChanges(userActed: Bool) async throws {
        let config = Flag(false)
        let admin = FakeAdmin()
        admin.onRun = { config.value = true }
        let service = ServiceController(registry: FakeRegistry(), admin: admin, env: ConfigSetupTests().environment(config: config))
        let kernel = SampleKernel()
        var view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        view.file.path = ServiceEnvironment.systemConfig
        kernel.respond(Methods.configGet.name, with: view)
        let store = KernelStore(connection: kernel)
        store.service = service
        let guide = service.firstRun
        guide.review(SampleKernel.firstProfile, from: .text("test"))
        guide.mode = .manual
        guide.install(service)
        #expect(await until { guide.step == .confirm })
        guide.leave(.finished)
        #expect(guide.pending)
        if userActed { store.setTun(true) }
        store.start()
        #expect(await until { !guide.pending && store.capture != nil && !store.captureBusy })
        #expect(store.capture?.actual.tun == userActed)
        #expect(store.capture?.actual.systemProxy == false)
        await store.refreshAll()
        #expect(kernel.calls.filter { $0 == "capture.set" }.count == 1)
    }
}
