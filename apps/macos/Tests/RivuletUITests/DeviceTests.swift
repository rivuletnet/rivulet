import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@Suite struct DeviceShapeTests {
    @Test func thePanelsAddressOpensInABrowser() {
        func address(_ listen: String, tls: Bool = false, local: String? = "192.0.2.7") -> String? {
            var http: [String: JSONValue] = ["listen": .string(listen), "listen_port": .number(9091)]
            if tls { http["tls"] = .object(["certificate_path": .string("a.pem")]) }
            return DeviceShape.panelAddress(.object(["control": .object(["http": .object(http)])]), local: local)?.absoluteString
        }
        #expect(address("127.0.0.1") == "http://127.0.0.1:9091")
        #expect(address("0.0.0.0") == "http://192.0.2.7:9091")
        #expect(address("::", local: nil) == "http://127.0.0.1:9091")
        #expect(address("fd00::1", tls: true) == "https://[fd00::1]:9091")
        #expect(DeviceShape.panelAddress(.object([:]), local: nil) == nil)
        #expect(LocalAddress.ipv4(gateway: nil)?.hasPrefix("169.254.") != true)
    }

    @Test func everythingIsOffUntilSet() {
        let empty: JSONValue = .object([:])
        #expect(DeviceShape.proxyPort(empty) == nil && DeviceShape.panel(empty) == nil)
        #expect(DeviceShape.accounts(empty) == 0 && DeviceShape.proxyInbounds(empty).isEmpty)
    }

    @Test func changesReplaceOneItemAndKeepTheRest() throws {
        let d: JSONValue = .object([
            "proxy": .object(["name": .string("mixed-in"), "port": .number(7488)]),
            "control": .object(["accounts": .array([.object(["username": .string("admin")])])]),
        ])
        #expect(DeviceShape.proxy(port: 1080, in: d) == ["proxy": .object(["name": .string("mixed-in"), "port": .number(1080)])])
        let edited = JSONValue.object(DeviceShape.proxy(port: 1080, in: d))
        let off = JSONValue.object(DeviceShape.proxy(enabled: false, in: edited))
        #expect(DeviceShape.proxyPort(off) == nil && DeviceShape.proxyInbounds(off).isEmpty)
        #expect(JSONValue.object(DeviceShape.proxy(enabled: true, in: off)) == edited)
        let opened = try #require(DeviceShape.panel(listen: DeviceShape.anyAddress, port: 9091, in: d)["control"])
        #expect(opened["accounts"]?.arrayValue?.count == 1, "accounts stay")
        #expect(opened["http"] == .object(["listen": .string("0.0.0.0"), "listen_port": .number(9091)]))
        let first = JSONValue.object(DeviceShape.panel(enabled: true, in: d))
        #expect(DeviceShape.panel(first)?.port == 7489)
        let secured: JSONValue = .object(["control": .object([
            "http": .object(["listen": .string("::"), "listen_port": .number(9091), "tls": .object(["key_path": .string("key")])]),
            "accounts": .array([]),
        ])])
        let closed = JSONValue.object(DeviceShape.panel(enabled: false, in: secured))
        #expect(DeviceShape.panel(closed) == nil && DeviceShape.panelAddress(closed, local: nil) == nil)
        #expect(JSONValue.object(DeviceShape.panel(enabled: true, in: closed)) == secured)
        #expect(DeviceShape.identity("wg", value: [:]) == ["endpoints": .object(["wg": .null])])
    }

    @Test func accountsAreRewrittenWholeAndKeepTheRest() throws {
        let admin = DeviceShape.account(username: "admin", hash: "$argon2id$x", level: "destructive")
        let d: JSONValue = .object([
            "control": .object([
                "http": .object(["listen": .string("127.0.0.1"), "listen_port": .number(9091)]),
                "accounts": .array([admin]),
            ])
        ])
        #expect(DeviceShape.accountList(d) == [admin])
        let phone = DeviceShape.account(username: "phone", hash: "$argon2id$y", level: "read_only")
        let added = try #require(DeviceShape.accounts([admin, phone], in: d)["control"])
        #expect(added["accounts"]?.arrayValue?.count == 2 && added["http"] != nil, "the port stays")
        let lowered = DeviceShape.account(admin, level: "read_only")
        #expect(lowered["level"] == .string("read_only") && lowered["password_hash"] == .string("$argon2id$x"))
        // The last account gone, the key goes; with nothing else, control does.
        #expect(DeviceShape.accounts([], in: d)["control"]?["accounts"] == nil)
        #expect(DeviceShape.accounts([], in: .object(["control": .object(["accounts": .array([admin])])])) == ["control": .null])
    }

    @Test func accountNamesAndLevelsAreTheKernels() {
        #expect(DeviceShape.validUsername("me@home.lan") && DeviceShape.validUsername("a_b-c.1"))
        #expect(!DeviceShape.validUsername("") && !DeviceShape.validUsername("a b") && !DeviceShape.validUsername("名字"))
        #expect(!DeviceShape.validUsername(String(repeating: "a", count: 65)))
        #expect(Set(DeviceShape.accountLevels.map(\.level)) == Set(Level.knownCases.map(\.rawValue)))
    }

    /// Use the same helper as the signed app when supplied by its packaging job.
    static let builtKernel: String? = {
        let path = ProcessInfo.processInfo.environment["RIVULET_KERNEL"]
            ?? URL(fileURLWithPath: #filePath).appending(path: "../../../../../target/debug/rivulet").standardized.path
        return FileManager.default.isExecutableFile(atPath: path) ? path : nil
    }()

    @Test(.enabled(if: builtKernel != nil)) func passwordsAreHashedByTheKernel() async throws {
        let kernel = try #require(Self.builtKernel)
        let hash = try await ServiceEnvironment.hashPassword("correct horse", kernel: kernel).get()
        #expect(hash.hasPrefix("$argon2id$"))
        let empty = await ServiceEnvironment.hashPassword("", kernel: kernel)
        #expect((try? empty.get()) == nil)
        let missing = await ServiceEnvironment.hashPassword("x", kernel: "/nonexistent/rivulet")
        #expect((try? missing.get()) == nil)
    }

    @Test func wireGuardNeedsItsKeyAndAddressHere() {
        let required = ["private_key", "address"]
        #expect(DeviceShape.missing(required, identity: [:]) == required)
        #expect(DeviceShape.missing(required, identity: ["private_key": .string("k"), "address": .array([.string("10.0.0.2/32")])]).isEmpty)
        #expect(DeviceShape.placeholder("listen_port") == "自动" && DeviceShape.placeholder("hostname") == "这台设备的名字")
        // The device's fields follow the schema's `x-rivulet-types`.
        let catalog = Catalog(schema: SampleKernel.schema)
        #expect(DeviceShape.identityFields("wireguard", catalog: catalog).sorted() == ["address", "listen_port", "private_key"])
        let tailscale = Set(DeviceShape.identityFields("tailscale", catalog: catalog))
        #expect(tailscale.isSuperset(of: ["hostname", "auth_key", "exit_node", "advertise_exit_node", "listen_port"]) && !tailscale.contains("private_key"))
        #expect(DeviceShape.identityFields("socks", catalog: catalog).isEmpty)
    }
}

@MainActor @Suite struct DeviceStoreTests {
    @Test func editingPanelPortPreservesPrivateSettingsAndRejectsStaleAccounts() async throws {
        let kernel = SampleKernel()
        let account = DeviceShape.account(username: "reader", hash: "stored", level: "read_only")
        let http: JSONValue = .object(["listen": .string("::1"), "listen_port": .number(9091), "tls": .object([:])])
        let settings: JSONValue = .object(["control": .object(["http": http, "accounts": .array([account])])])
        kernel.respond(Methods.deviceGet.name, with: DeviceSettings(generation: 63, settings: settings))
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.device?.generation == 63 && store.status.isOpen })
        let controls = PanelBindings(store: store, settings: settings)
        store.portDraft[.panel] = "65536"
        store.finishPort(.panel)
        #expect(store.portDraft[.panel] == nil)
        store.portDraft[.panel] = "9091"
        store.finishPort(.panel)
        #expect(!store.deviceBusy)
        kernel.respond(Methods.deviceGet.name, with: DeviceSettings(generation: 64, settings: settings))
        store.portDraft[.panel] = "9092"
        store.finishPort(.panel)
        try #require(await until { !store.deviceBusy && store.device?.generation == 64 })
        let sent = try #require(kernel.sent.last { $0.method == Methods.deviceSet.name }?.params)
        let update = try JSONDecoder().decode(DeviceUpdate.self, from: Data(sent.utf8))
        let control = try #require(update.changes["control"])
        #expect(update.baseGeneration == 63 && control["accounts"] == .array([account]))
        #expect(control["http"]?["listen"] == .string("::1") && control["http"]?["listen_port"] == .number(9092))
        #expect(control["http"]?["tls"] == .object([:]))
        #expect(!controls.replaceAccounts([]) && !store.deviceBusy)
    }

    @Test(arguments: [KernelStore.Listener.proxy, .panel])
    func leavingAndSwitchingOffConsumeEachDraftOnce(_ listener: KernelStore.Listener) async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        func settings(_ port: Int, enabled: Bool = true) -> JSONValue {
            let empty = JSONValue.object([:])
            return .object(listener == .proxy ? DeviceShape.proxy(enabled: enabled, port: port, in: empty)
                : DeviceShape.panel(enabled: enabled, port: port, in: empty))
        }
        func next(_ generation: UInt64, _ settings: JSONValue) {
            kernel.respond(Methods.deviceGet.name, with: DeviceSettings(generation: generation, settings: settings))
        }
        func lastChange() throws -> JSONValue {
            let sent = try #require(kernel.sent.last { $0.method == Methods.deviceSet.name }?.params)
            return try JSONDecoder().decode(DeviceUpdate.self, from: Data(sent.utf8)).changes
        }
        next(20, settings(8129))
        store.start()
        try #require(await until { store.device?.generation == 20 })
        store.portDraft[listener] = "8130"
        next(21, settings(8130))
        store.finishPort(listener)
        store.finishPort(listener)
        try #require(await until { !store.deviceBusy && store.device?.generation == 21 })
        #expect(try lastChange() == settings(8130))
        store.portDraft[listener] = "8131"
        next(22, settings(8131, enabled: false))
        store.finishPort(listener, enabled: false)
        store.finishPort(listener)
        try #require(await until { !store.deviceBusy && store.device?.generation == 22 })
        #expect(try lastChange() == settings(8131, enabled: false))
        #expect(kernel.calls.filter { $0 == Methods.deviceSet.name }.count == 2)
        store.finishPort(listener, enabled: true)
        try #require(await until { !store.deviceBusy })
        #expect(try lastChange() == settings(8131))
    }

    @Test func leavingWhileBusyUsesTheNewGenerationAndName() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.device != nil })
        let renamed: JSONValue = .object(["proxy": .object(["name": .string("new"), "port": .number(7488)])])
        kernel.respond(Methods.deviceGet.name, with: DeviceSettings(generation: 53, settings: renamed))
        store.portDraft[.proxy] = "8132"
        store.setDevice(renamed.objectValue!)
        store.finishPort(.proxy)
        try #require(await until { !store.deviceBusy && kernel.calls.filter { $0 == Methods.deviceSet.name }.count == 2 })
        let sent = try #require(kernel.sent.last { $0.method == Methods.deviceSet.name }?.params)
        let update = try JSONDecoder().decode(DeviceUpdate.self, from: Data(sent.utf8))
        #expect(update.baseGeneration == 53)
        #expect(update.changes["proxy"] == .object(["name": .string("new"), "port": .number(8132)]))
    }

    @Test func serviceShortcutTargetsOnlyOneSettingsVisit() {
        let model = WindowModel(store: KernelStore(connection: SampleKernel()))
        model.openSettings(.service)
        #expect(model.page == .settings && model.settingsPane == .service)
        model.page = .overview
        model.page = .settings
        #expect(model.settingsPane == nil)
        model.detach()
    }

    @Test func readsAndWritesWithTheGeneration() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.device != nil })
        #expect(DeviceShape.proxyPort(store.device!.settings) == 7488)
        store.setDevice(DeviceShape.proxy(enabled: false, in: store.device!.settings))
        #expect(await until { kernel.calls.contains("device.set") && !store.deviceBusy })
        let sent = kernel.sent.last { $0.method == "device.set" }?.params ?? ""
        #expect(sent.contains("\"base_generation\":52") && sent.contains("\"enabled\":false"))
    }
}
