import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@MainActor @Suite struct ConfigSetupTests {
    func environment(config: Flag, cli: Flag = Flag(false), signing: String? = nil, check: String? = nil, unsafe: String? = nil) -> ServiceEnvironment {
        var e = ServiceEnvironment(
            bundledKernel: "/Applications/Rivulet.app/Contents/Helpers/rivulet", bundledBuild: "0.0.0+aaa",
            cliServiceInstalled: { cli.value }, signingProblem: signing, systemConfigExists: { config.value },
            existingConfig: { "/Users/alice/.config/rivulet/config.jsonc" }, example: "/Applications/Rivulet.app/ex.jsonc",
            check: { _ in check }, userName: "alice", unsafeConfigAncestor: { unsafe })
        // Unsigned builds use the admin path anyway; signed ones here use SMAppService.
        e.useSMAppService = true
        e.wanted = { false }
        e.setWanted = { _ in }
        return e
    }

    @Test func switchingOnWithoutAConfigurationAsksForOne() {
        let r = FakeRegistry()
        let config = Flag(false)
        let s = ServiceController(registry: r, admin: FakeAdmin(), env: environment(config: config))
        var asked = false
        s.onNeedsConfig = { asked = true }
        s.set(true)
        #expect(s.needsConfig && asked && r.calls.isEmpty, "nothing registered without a configuration")
        #expect(!s.hasConfig)
    }

    @Test func theExistingDirectoryIsCopiedOwnedByTheUserThenTheServiceStarts() async {
        let r = FakeRegistry()
        let admin = FakeAdmin()
        let config = Flag(false)
        admin.onRun = { config.value = true }
        let s = ServiceController(registry: r, admin: admin, env: environment(config: config))
        s.set(true)
        #expect(await s.setUpConfig(.directory("/Users/alice/.config/rivulet")))
        let command = try! #require(admin.commands.first)
        #expect(admin.commands.count == 1)
        // Root owns the tree first; the user's files are read with the user's rights; no links.
        let unlink = "find '/usr/local/etc/rivulet' \\( -type l -o \\( -type f -links +1 \\) \\) -delete"
        #expect(command.hasPrefix("mkdir -p '/usr/local/etc/rivulet' && \(unlink) && chown -R root:wheel '/usr/local/etc/rivulet' && "))
        #expect(command.contains("sudo -u 'alice' /usr/bin/tar -C '/Users/alice/.config/rivulet' -cf - . | /usr/bin/tar -C '/usr/local/etc/rivulet' -xkf -"))
        // Directories stay root's; only regular files are the user's.
        #expect(command.hasSuffix("find '/usr/local/etc/rivulet' -type d -exec chown root:wheel {} + -exec chmod 0755 {} + && find '/usr/local/etc/rivulet' -type f -links 1 -exec chown 'alice':staff {} + -exec chmod u+rw {} +"))
        #expect(!command.contains("go+r"))
        #expect(!s.needsConfig && r.calls == ["register"] && s.state == .on)
        #expect(
            s.setUpCommand(.file("/tmp/my config.jsonc")).contains(
                "[ ! -e '/usr/local/etc/rivulet/config.jsonc' ] && [ ! -L '/usr/local/etc/rivulet/config.jsonc' ] && sudo -u 'alice' /bin/cat '/tmp/my config.jsonc' > '/usr/local/etc/rivulet/config.jsonc' && chmod 0600"))
        #expect(s.setUpCommand(.example("/x/minimal.jsonc")).contains("/bin/cat '/x/minimal.jsonc' > '/usr/local/etc/rivulet/config.jsonc' && chmod 0600"))
    }

    @Test func anUnsafeParentDirectoryStopsTheSetUp() async {
        let admin = FakeAdmin()
        let s = ServiceController(registry: FakeRegistry(), admin: admin, env: environment(config: Flag(false), unsafe: "/usr/local/etc"))
        #expect(await !s.setUpConfig(.directory("/Users/alice/.config/rivulet")))
        #expect(admin.commands.isEmpty, "nothing runs as root")
        #expect(s.message?.contains("/usr/local/etc") == true)
    }

    @Test func ancestorsMustBeRootsAndClosed() {
        func attrs(_ owner: Int, _ mode: Int, _ type: FileAttributeType = .typeDirectory) -> [FileAttributeKey: Any] {
            [.type: type, .ownerAccountID: NSNumber(value: owner), .posixPermissions: NSNumber(value: mode)]
        }
        let safe: [String: [FileAttributeKey: Any]] = ["/usr": attrs(0, 0o755), "/usr/local": attrs(0, 0o755)]
        #expect(ServiceController.unsafeAncestor(of: "/usr/local/etc/rivulet") { safe[$0] } == nil)
        var brew = safe
        brew["/usr/local/etc"] = attrs(501, 0o755)
        #expect(ServiceController.unsafeAncestor(of: "/usr/local/etc/rivulet") { brew[$0] } == "/usr/local/etc")
        var open = safe
        open["/usr/local"] = attrs(0, 0o775)
        #expect(ServiceController.unsafeAncestor(of: "/usr/local/etc/rivulet") { open[$0] } == "/usr/local")
        var link = safe
        link["/usr/local/etc"] = attrs(0, 0o755, .typeSymbolicLink)
        #expect(ServiceController.unsafeAncestor(of: "/usr/local/etc/rivulet") { link[$0] } == "/usr/local/etc")
    }

    @Test func aMissingRelativeFileIsNamedPlainly() {
        let out = "rivulet: /usr/local/etc/rivulet/config.jsonc: rule set 'cn': /usr/local/etc/rivulet/./rules/cn.json: No such file or directory (os error 2)"
        #expect(ServiceController.explainCheck(out) == "缺少规则集 cn 的文件 ./rules/cn.json（/usr/local/etc/rivulet）")
        let other = "rivulet: /usr/local/etc/rivulet/config.jsonc:4:9: /outbounds/0/server: missing\n/usr/local/etc/rivulet/config.jsonc is invalid (1 problem)"
        #expect(ServiceController.explainCheck(other) == "4:9: /outbounds/0/server: missing")
    }

    @Test func aConfigurationThatFailsTheCheckDoesNotStart() async {
        let r = FakeRegistry()
        let admin = FakeAdmin()
        let config = Flag(false)
        admin.onRun = { config.value = true }
        let s = ServiceController(registry: r, admin: admin, env: environment(config: config, check: "line 3: bad"))
        #expect(await !s.setUpConfig(.example("/x.jsonc")))
        #expect(s.message?.contains("line 3: bad") == true && r.calls.isEmpty)
        // A cancelled password prompt leaves everything as it was.
        let cancelled = FakeAdmin()
        cancelled.result = .failure(ServiceError("User canceled.", cancelled: true))
        let s2 = ServiceController(registry: r, admin: cancelled, env: environment(config: Flag(false)))
        #expect(await !s2.setUpConfig(.example("/x.jsonc")) && s2.note == nil)
        // Any other failure: a few words, the command's own in the tooltip.
        let failing = FakeAdmin()
        failing.result = .failure(ServiceError("rivulet: cannot create /usr/local/etc/rivulet: Read-only file system"))
        let s3 = ServiceController(registry: r, admin: failing, env: environment(config: Flag(false)))
        #expect(await !s3.setUpConfig(.example("/x.jsonc")))
        #expect(s3.note == "放配置失败" && s3.failure?.detail == "cannot create /usr/local/etc/rivulet: Read-only file system")
    }

    @Test func withoutATeamSignatureTheSwitchUsesTheAdministratorPassword() async {
        let r = FakeRegistry()
        let admin = FakeAdmin()
        let cli = Flag(false)
        let s = ServiceController(registry: r, admin: admin, env: environment(config: Flag(true), cli: cli, signing: "ad hoc"))
        #expect(s.adminMode && s.state == .off && s.switchable)
        #expect(s.help.contains("管理员密码"))
        admin.onRun = { cli.value = true }
        s.set(true)
        #expect(await until { !s.busy })
        #expect(admin.commands == ["'/Applications/Rivulet.app/Contents/Helpers/rivulet' service install --allow-console-user --json"] && s.state == .on)
        #expect(r.calls.isEmpty, "no SMAppService registration")
        admin.onRun = { cli.value = false }
        s.set(false)
        #expect(await until { !s.busy })
        #expect(admin.commands.last == "'/Applications/Rivulet.app/Contents/Helpers/rivulet' service uninstall --json" && s.state == .off)
    }

    /// The first install with the administrator password; `fails` is what it prints when the
    /// configuration was copied but the service could not be installed.
    func firstInstall(device: String?, legacy: Bool = false, check: String? = nil, convert: String? = nil, fails: String? = nil) async
        -> (ServiceController, FakeAdmin, [String])
    {
        let cli = Flag(false)
        let config = Flag(false)
        var e = environment(config: config, cli: cli, signing: "ad hoc", check: check)
        let converted = Calls()
        e.isLegacy = { _ in legacy }
        e.convert = { path in converted.add(path); return convert }
        e.deviceSettings = { device }
        let admin = FakeAdmin()
        admin.onRun = {
            config.value = true
            cli.value = fails == nil
        }
        if let fails { admin.result = .failure(ServiceError(fails)) }
        let s = ServiceController(registry: FakeRegistry(), admin: admin, env: e)
        if await s.setUpConfig(.directory("/Users/alice/.config/rivulet")) { _ = await until { !s.busy } }
        return (s, admin, converted.items)
    }

    @Test func theFirstInstallAsksOnceForTheConfigurationAndTheService() async throws {
        let kernel = " && '/Applications/Rivulet.app/Contents/Helpers/rivulet' service install --allow-console-user"
        let (s, admin, _) = await firstInstall(device: "/Users/alice/.local/state/rivulet/device.jsonc")
        #expect(admin.commands.count == 1 && s.state == .on && s.startedAt != nil && s.note == nil)
        let command = try #require(admin.commands.first)
        #expect(command.hasPrefix(s.setUpCommand(.directory("/Users/alice/.config/rivulet")) + kernel))
        // The install names the configuration and, when there are any, this user's device settings.
        #expect(command.hasSuffix("\(kernel) --config '/usr/local/etc/rivulet/config.jsonc' --device-settings '/Users/alice/.local/state/rivulet/device.jsonc' --json"))
        let (_, without, _) = await firstInstall(device: nil)
        #expect(without.commands.last?.hasSuffix("\(kernel) --config '/usr/local/etc/rivulet/config.jsonc' --json") == true)
    }

    @Test func dismissingTheOnlyPromptLeavesNothingAndAsksAgain() async {
        let config = Flag(false), cli = Flag(false)
        let admin = FakeAdmin()
        admin.result = .failure(ServiceError("User canceled.", cancelled: true))
        let s = ServiceController(registry: FakeRegistry(), admin: admin, env: environment(config: config, cli: cli, signing: "ad hoc"))
        let guide = s.firstRun
        guide.review(SampleKernel.firstProfile, from: .text("test"))
        guide.install(s)
        #expect(await until { guide.error != nil })
        #expect(guide.step == .review && guide.error != nil && !guide.pending && s.state == .off && !s.busy && s.failure == nil)
        admin.result = .success(())
        admin.onRun = { config.value = true; cli.value = true }
        guide.install(s)
        #expect(await until { guide.step == .confirm })
        #expect(guide.pending && s.state == .on && admin.commands.count == 2)
    }

    @Test func aServiceThatFailsToInstallKeepsTheConfigurationForARetry() async {
        let (s, admin, _) = await firstInstall(device: nil, fails: "rivulet: launchctl bootstrap failed")
        #expect(s.failure?.step == .install && s.failure?.detail == "launchctl bootstrap failed" && s.state == .off)
        admin.result = .success(())
        s.firstRun.retry(s)
        #expect(await until { admin.commands.count == 2 && !s.busy })
        #expect(admin.commands.count == 2 && admin.commands[1].hasPrefix("'/Applications/Rivulet.app/Contents/Helpers/rivulet' service install"), "no second copy")
        #expect(admin.commands[1].contains("--config '/usr/local/etc/rivulet/config.jsonc'"))
        // The kernel refuses a bad configuration before it installs anything: the check's words.
        let (bad, _, _) = await firstInstall(device: nil, check: "line 3: bad", fails: "{}")
        #expect(bad.message == "配置检查失败：line 3: bad" && bad.failure == nil && bad.state == .off)
    }

    @Test func aLegacyConfigurationOnlyHasToConvert() async {
        // The kernel's check refuses the legacy layout; the offline conversion decides.
        let (s, admin, _) = await firstInstall(device: nil, legacy: true, check: "unknown field in a portable profile")
        #expect(admin.commands.count == 1 && s.state == .on)
        let (failed, failedAdmin, converted) = await firstInstall(
            device: nil, legacy: true, convert: "config.jsonc:3:5: /outbounds/0/server: missing", fails: "{}")
        #expect(converted == ["/usr/local/etc/rivulet/config.jsonc"] && failedAdmin.commands.count == 1)
        #expect(failed.message == "旧格式配置转换失败：config.jsonc:3:5: /outbounds/0/server: missing" && failed.state == .off)
    }
}

final class Calls: @unchecked Sendable {
    private let lock = NSLock()
    private var list: [String] = []
    func add(_ s: String) { lock.withLock { list.append(s) } }
    var items: [String] { lock.withLock { list } }
}

@Suite struct ConfigTextTests {
    @Test func historyAndChangesInWords() {
        #expect(ConfigText.source(.write) == "改了配置文件" && ConfigText.source(.overlayExpired) == "临时修改到期")
        let p = Plan(
            affected: [], components: [
                Changed(change: .added, kind: .outbound, name: "a"), Changed(change: .modified, kind: .outbound, name: "b"),
            ],
            dnsRulesChanged: false, dnsSettingsChanged: true, routeRulesChanged: true, routeSettingsChanged: false)
        #expect(ConfigText.changes(p) == "新增 a，修改 b，路由规则变了，DNS 变了")
        // A version that itemizes nothing but changed the device settings.
        let device = HistoryEntry(appliedAtMs: 1, changed: [.device], changes: HistoryWordsTests.changes(), generation: 2)
        let same = HistoryEntry(appliedAtMs: 0, changes: HistoryWordsTests.changes(), generation: 1)
        #expect(ConfigText.changesSomething(device) && !ConfigText.changesSomething(same))
        #expect(ConfigText.history([same, device], current: 3).map(\.generation) == [2])
        #expect(ConfigText.history([same, device], current: 1).map(\.generation) == [1, 2])
        #expect(ConfigText.fileChanged(onDisk: "{}\n", loaded: "{}") == false)
        #expect(ConfigText.fileChanged(onDisk: "{ }", loaded: "{}"))
    }
}

@MainActor @Suite struct ConfigModelTests {
    @Test func noticesTheFileChangedOutsideAndApplies() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        let file = URL(fileURLWithPath: SampleKernel.configPath)
        try FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try SampleKernel.configText.write(to: file, atomically: true, encoding: .utf8)
        let model = WindowModel(store: store)
        model.attach()
        model.page = .config
        let config = try #require(model.config)
        #expect(await until { config.generation == 52 && config.history.first?.generation == 52 })
        #expect(!config.changedOutside && config.overlays.count == 1)
        try (SampleKernel.configText + "// changed\n").write(to: file, atomically: true, encoding: .utf8)
        #expect(await until(.seconds(5)) { config.changedOutside && config.outsidePlan != nil })
        config.applyOutside()
        #expect(await until { kernel.sent.contains { $0.method == "config.apply" && $0.params.contains("changed") } })
        config.rollback(to: 50)
        #expect(await until { kernel.sent.contains { $0.method == "config.rollback" && $0.params.contains("50") } })
        config.revoke(config.overlays[0])
        #expect(await until { kernel.calls.contains("overlay.remove") })
        model.detach()
        try? FileManager.default.removeItem(at: file)
    }
}
