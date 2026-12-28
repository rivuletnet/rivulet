import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

@Suite struct EndpointDraftTests {
    let catalog = Catalog(schema: SampleKernel.schema)

    @Test func namesAreNumberedPastTakenOnes() {
        #expect(ComponentNames.unique("ts", taken: []) == "ts")
        #expect(ComponentNames.unique("ts", taken: ["ts", "ts-2"]) == "ts-3")
        #expect(ComponentNames.from(file: "my office.conf") == "myoffice")
        #expect(ComponentNames.from(file: "办公室.conf") == "办公室")
        #expect(ComponentNames.from(file: "!!.conf") == nil)
    }

    @Test func aListSaysWhatAnEndpointIsAndItsName() {
        #expect(EndpointKind.words("tailscale", name: "ts-2") == ("Tailscale", "ts-2"))
        #expect(EndpointKind.words("wireguard", name: "wg") == ("WireGuard", "wg"))
        #expect(EndpointKind.words("tailscale", name: "tailscale") == ("Tailscale", nil))
        #expect(EndpointKind.words("wireguard", name: "wireguard-2") == ("WireGuard", "wireguard-2"))
    }

    @Test func splitsSharedAndDeviceFieldsAndKeepsThePeersKeysWithThem() {
        let entry: JSONValue = .object([
            "name": .string("wg"), "type": .string("wireguard"), "mtu": .number(1380),
            "peers": .array([.object(["public_key": .string("A"), "allowed_ips": .array([.string("10.0.0.0/8")])])]),
        ])
        let identity: [String: JSONValue] = [
            "private_key": .string("k"), "unknown": .bool(true),
            "peers": .object(["A": .object(["pre_shared_key": .string("psk")]), "gone": .object(["pre_shared_key": .string("x")])]),
        ]
        var d = EndpointDraft(type: "wireguard", name: "wg", deviceFields: DeviceShape.identityFields("wireguard", catalog: catalog), entry: entry, identity: identity)
        #expect(d.peers.count == 1 && d.peers[0].preSharedKey == .string("psk"))
        #expect(d["mtu"] == .number(1380) && d["private_key"] == .string("k"))
        // Fields go back where they are kept.
        d["listen_port"] = .number(51820)
        d["udp_timeout"] = .string("1m")
        #expect(d.device["listen_port"] == .number(51820) && d.shared["udp_timeout"] == .string("1m"))
        // A changed public key takes its pre-shared key along; peers no longer listed drop theirs.
        d.peers[0].value["public_key"] = .string("B")
        #expect(d.identity["peers"] == .object(["B": .object(["pre_shared_key": .string("psk")])]))
        #expect(d.identity["unknown"] == .bool(true))
        #expect(d.entry["peers"]?.arrayValue?.first?["public_key"] == .string("B"))
        #expect(d.entry["name"] == .string("wg") && d.entry["type"] == .string("wireguard"))
        #expect(d.entry["private_key"] == nil)
    }

    @Test func layoutMixesBothKindsAndLeavesNothingOut() {
        for type in ["tailscale", "wireguard"] {
            let (primary, more) = EndpointDraft.layout(type, catalog: catalog)
            let shown = Set(primary + more)
            #expect(shown.count == primary.count + more.count, "\(type) lists a field twice")
            for f in DeviceShape.identityFields(type, catalog: catalog) { #expect(shown.contains(f), "\(type).\(f)") }
            for f in shown { #expect(EndpointDraft.field(f, type: type, catalog: catalog) != nil, "\(type).\(f) has a schema") }
            #expect(!shown.contains("peers") && !shown.contains("name") && !shown.contains("type"))
        }
        #expect(EndpointDraft.layout("wireguard", catalog: catalog).primary == ["private_key", "address"])
        // What an ordinary user changes; the server's address only for one's own.
        #expect(EndpointDraft.layout("tailscale", catalog: catalog).primary == ["hostname", "accept_routes"])
        #expect(EndpointDraft.layout("tailscale", ownServer: true, catalog: catalog).primary == ["control_url", "auth_key"])
    }

    @Test func problemsNameWhatIsMissing() {
        var d = EndpointDraft(type: "wireguard", name: "wg", deviceFields: DeviceShape.identityFields("wireguard", catalog: catalog))
        #expect(d.problem(taken: ["wg"], isNew: true) == "名字「wg」已经有了")
        d.name = "office"
        #expect(d.problem(taken: [], isNew: true) == "至少要有一个对端")
        d.addPeer()
        #expect(d.problem(taken: [], isNew: true) == "对端 1 缺公钥")
        d.peers[0].value = ["public_key": .string("A"), "allowed_ips": .array([.string("0.0.0.0/0")])]
        #expect(d.problem(taken: [], isNew: true) == nil)
    }

    @Test func readsAWgQuickFile() throws {
        let conf = try WireGuardConf.parse(SampleKernel.wireGuardConf + "\nTable = off\n")
        #expect(conf.addresses == ["10.66.0.9/32", "fd66::9/128"] && conf.ignored == ["DNS", "Table"])
        let d = conf.draft(name: "office", deviceFields: DeviceShape.identityFields("wireguard", catalog: catalog))
        #expect(d.device["private_key"]?.stringValue?.hasPrefix("yAnz") == true && d.device["listen_port"] == nil)
        let peer = d.entry["peers"]?.arrayValue?.first
        #expect(peer?["address"] == .string("vpn.example.net") && peer?["port"] == .number(51820))
        #expect(peer?["persistent_keepalive_interval"] == .string("25s"))
        #expect(d.problem(taken: [], isNew: true) == nil)
        #expect(WireGuardConf.endpoint("[2001:db8::1]:51820") == ("2001:db8::1", 51820))
        #expect(throws: WireGuardConf.ParseError.line(1, "nonsense")) { try WireGuardConf.parse("nonsense") }
        #expect(throws: WireGuardConf.ParseError.notWireGuard) { try WireGuardConf.parse("# empty\n") }
    }

    @Test func keysMatchWgPubkey() {
        // `echo yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk= | wg pubkey`
        #expect(WireGuardKey.publicKey("yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=") == "HIgo9xNzJMWLKASShiTqIybxZ0U3wGLiUeJ1PKf8ykw=")
        #expect(WireGuardKey.publicKey("short") == nil)
        #expect(WireGuardKey.publicKey(WireGuardKey.generate()) != nil)
        #expect(WireGuardKey.short("xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=") == "xTIB…8Dg=")
    }

    @Test func pageReadsStateKeysAndTraffic() {
        let component = ConfigSummary.Component(
            name: "wg", type: "wireguard", kind: .endpoint,
            value: .object(["peers": .array([.object(["public_key": .string(SampleKernel.wireGuardPeers[0]), "address": .string("::1"), "port": .number(1)])])]))
        let stats = Stats(
            activeFlows: 0, downloadedBytes: 0, outbounds: [OutboundStats(activeFlows: 2, downloadedBytes: 9, name: "wg", uploadedBytes: 3)],
            residentBytes: 0, uploadedBytes: 0)
        let off = WireGuardView(component: component, device: SampleKernel.device.settings, runtime: nil, stats: nil)
        #expect(!off.works && off.missing == ["private_key", "address"] && off.stateText == "这台设备上不生效")
        let on = WireGuardView(
            component: component, device: SampleKernel.wireGuardDevice.settings,
            runtime: RuntimeState(components: [ComponentStatus(kind: "endpoint", name: "wg", status: "running")], mode: "rule", selectors: [:]), stats: stats)
        #expect(on.works && on.stateText == "运行中" && on.listenPort == 51820 && on.publicKey != nil)
        #expect(on.uploaded == 3 && on.downloaded == 9 && on.activeFlows == 2)
        // The kernel does not list one that carried nothing.
        let idle = WireGuardView(
            component: component, device: SampleKernel.wireGuardDevice.settings, runtime: nil,
            stats: Stats(activeFlows: 0, downloadedBytes: 0, outbounds: [], residentBytes: 0, uploadedBytes: 0))
        #expect(idle.uploaded == 0 && idle.downloaded == 0 && idle.activeFlows == 0 && off.uploaded == nil)
        #expect(on.peers.first?.endpoint == "[::1]:1" && on.peers.first?.hasPreSharedKey == true)
        #expect(on.peers.first?.lastHandshakeMs == nil && on.onlinePeers == nil && on.boundPort == nil)
        #expect(on.directory(search: "", scope: .offline).rows.isEmpty)
        // While it runs, the kernel's port and peers; a peer it does not know has none.
        let now = Date(timeIntervalSince1970: 1_800_000_000)
        let live = WireGuardView(
            component: component, device: SampleKernel.wireGuardDevice.settings,
            runtime: RuntimeState(components: [SampleKernel.wireGuardRunning(now: now)], mode: "rule", selectors: [:]), stats: stats)
        #expect(live.boundPort == 51820 && live.onlinePeers == 1)
        let first = live.peers.first
        #expect(first?.online == true && first?.lastHandshakeMs == 1_800_000_000_000 - 38_000)
        #expect(first?.received == 1_212_000_000 && first?.sent == 94_500_000)
        #expect(live.directory(search: " [::1] ", scope: .online).rows == live.peers)
        #expect(live.directory(search: SampleKernel.wireGuardPeers[0], scope: .all).rows == live.peers)
        #expect(live.directory(search: "192.0.2.1", scope: .online).rows.isEmpty)
    }
}

@MainActor @Suite struct EndpointEditorTests {
    @Test func reservedBytesAreThreeNumbers() async {
        let store = KernelStore(connection: SampleKernel())
        store.start()
        #expect(await until { !store.catalog.isEmpty })
        let peers = EndpointDraft.field("peers", type: "wireguard", catalog: store.catalog)
        let reserved = store.catalog.fields(of: peers?.schema["items"] ?? .null).first { $0.name == "reserved" }
        #expect(reserved.map(store.catalog.input) == .numbers)
        #expect(FieldInput.numbers("1, 2，3") == .array([.number(1), .number(2), .number(3)]))
        #expect(FieldInput.numbers("1 2 3") == .array([.number(1), .number(2), .number(3)]))
        #expect(FieldInput.numbers("AQID") == .string("AQID"))
        #expect(FieldInput.numbers(" ") == nil)
        #expect(FieldInput.numbersText(.array([.number(0), .number(16), .number(255)])) == "0, 16, 255")
    }

    @Test func savesTheConfigurationThenTheDevice() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.device != nil && !store.endpoints.isEmpty && !store.catalog.isEmpty })
        let editor = EndpointEditor(store: store, endpoint: "wg")
        #expect(!editor.changed)
        editor.draft["private_key"] = .string("k")
        var saved: String?
        editor.save { saved = $0 }
        #expect(await until { saved == "wg" })
        // Only the device changed: no configuration write.
        #expect(!kernel.calls.contains("config.write"))
        let device = kernel.sent.last { $0.method == "device.set" }?.params ?? ""
        #expect(device.contains("\"private_key\":\"k\"") && device.contains("\"wg\""))
        editor.draft["mtu"] = .number(1280)
        saved = nil
        editor.save { saved = $0 }
        #expect(await until { saved == "wg" })
        let write = kernel.sent.last { $0.method == "config.write" }?.params ?? ""
        #expect(write.contains("upsert") && write.contains("1280"))
    }

    @Test func retryFinishesTheDeviceWithoutCreatingTheEndpointTwice() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { !store.endpoints.isEmpty && !store.catalog.isEmpty && store.device != nil })
        let editor = EndpointEditor(store: store, new: "wireguard")
        editor.draft.peers[0].value = ["public_key": .string("example"), "allowed_ips": .array([.string("10.10.0.0/16")])]
        kernel.respond(Methods.deviceSet.name, with: nil)
        var saved: String?
        editor.save { saved = $0 }
        try #require(await until { editor.error != nil && !editor.busy })
        #expect(!editor.isNew && saved == nil && editor.hasInput)
        var view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        var config = try #require(view.config.objectValue)
        config["endpoints"] = .array(Profile.endpoints(view.config) + [editor.draft.entry])
        view.config = .object(config)
        kernel.respond(Methods.configGet.name, with: view)
        kernel.respond(Methods.deviceSet.name, with: Version(generation: 54))
        editor.save { saved = $0 }
        #expect(await until { saved == "wg-2" })
        #expect(kernel.calls.filter { $0 == Methods.configWrite.name }.count == 1)
        #expect(kernel.calls.filter { $0 == Methods.deviceSet.name }.count == 2)
    }

    @Test func aNewEndpointIsNamedAndKeyed() async {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { !store.endpoints.isEmpty })
        let wg = EndpointEditor(store: store, new: "wireguard")
        #expect(wg.draft.name == "wg-2" && wg.draft.device["private_key"] != nil && wg.draft.peers.count == 1)
        #expect(EndpointEditor(store: store, new: "tailscale").draft.name == "ts-2")
    }

    private func written(_ kernel: SampleKernel) throws -> [JSONValue] {
        let write = try JSONDecoder().decode(
            WritePatch.self, from: Data(try #require(kernel.sent.last { $0.method == Methods.configWrite.name }).params.utf8))
        return try JSONDecoder().decode([JSONValue].self, from: Data(try #require(write.patch).utf8))
    }

    private func brief(_ ops: [JSONValue]) -> [String] {
        ops.map { op in ["op", "section", "name"].compactMap { op[$0]?.stringValue }.joined(separator: " ") }
    }

    @Test func tailscaleIsWrittenAtOnceAndGoesOnToItsLogin() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { !store.endpoints.isEmpty && !store.catalog.isEmpty })
        let window = WindowModel(store: store)
        window.add(.tailscale)
        #expect(window.adding == nil && window.settingUpTailscale && !kernel.calls.contains(Methods.configWrite.name))
        #expect(await window.tailscaleSetup.login() == nil)
        #expect(window.tailscaleSetup.pending == "ts-2" && window.tailscalePage.loggingIn == "ts-2")
        let ops = try written(kernel)
        #expect(brief(ops) == ["upsert endpoints ts-2"])
        #expect(ops[0]["value"] == .object(["name": .string("ts-2"), "type": .string("tailscale"), "accept_routes": .bool(true)]))
        #expect(!kernel.calls.contains(Methods.deviceSet.name))
        // Why it was not added is said.
        kernel.respond(Methods.configWrite.name, with: RpcError(code: ErrorCode.unsupported, message: "read-only"))
        window.tailscaleSetup.finish()
        #expect(await window.tailscaleSetup.login() == nil)
        #expect(window.tailscaleSetup.problem?.contains("read-only") == true)
    }

    @Test func theGuidesTailscaleStaysInTheGuideAndIsAddedOnce() async throws {
        let kernel = SampleKernel()
        let withOne = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        kernel.showNoEndpoints()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.configPath != nil && !store.catalog.isEmpty })
        let window = WindowModel(store: store)
        #expect(await window.tailscaleSetup.login(reusing: true) == nil && store.actionError == nil)
        #expect(window.page == .overview && window.tailscalePage.loggingIn == "ts")
        #expect(try brief(written(kernel)) == ["upsert endpoints ts"])
        // Another click goes on with the same one.
        let writes = kernel.calls.filter { $0 == Methods.configWrite.name }.count
        kernel.respond(Methods.configGet.name, with: withOne)
        kernel.showTailscaleLogin()
        await store.loadConfig()
        #expect(await window.tailscaleSetup.login(reusing: true)?.host() == "login.tailscale.com")
        // What the kernel met is said in the app's words, its own a tap away.
        kernel.respond(Methods.tailscaleStatus.name, with: [TailscaleStatus(code: .tailscaleFailed, error: "control: Dns: timed out", name: "ts", state: .starting)])
        await store.refreshTailscale()
        #expect(window.tailscaleSetup.problem == "Tailscale 出错" && window.tailscaleSetup.problemHelp == "control: Dns: timed out")
        #expect(kernel.calls.filter { $0 == Methods.configWrite.name }.count == writes && window.page == .overview)
        // Not wanted after all: the removal is reviewed.
        #expect(window.perform(.removeEndpoint("ts")) == nil && window.removing?.name == "ts")
        #expect(window.page == .overview)
    }

    @Test func onesOwnServerIsAskedForBeforeTheLogin() async throws {
        let store = KernelStore(connection: SampleKernel())
        store.start()
        #expect(await until { !store.endpoints.isEmpty && !store.catalog.isEmpty })
        let window = WindowModel(store: store)
        window.add(.tailscaleOwnServer)
        let editor = try #require(window.adding)
        #expect(editor.problem == "要填服务器地址")
        editor.draft["control_url"] = .string("https://headscale.example.net")
        #expect(editor.problem == nil && editor.draft["accept_routes"] == .bool(true))
    }

    /// The other device's endpoints are only read; one's own go into the file and its groups.
    @Test func aFollowedConfigurationTakesEndpointsOfItsOwn() async throws {
        let kernel = SampleKernel()
        kernel.showPhone(host: .connected)
        kernel.showFollow(.current)
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.followed && store.follow != nil && !store.catalog.isEmpty })
        let theirs = EndpointEditor(store: store, endpoint: "ts")
        #expect(theirs.theirs && theirs.removal == nil && theirs.memberOf.isEmpty)
        #expect(await store.addTailscale() == "ts-2")
        #expect(brief(try written(kernel)) == ["upsert endpoints ts-2"])

        let own = EndpointEditor(store: store, endpoint: SampleKernel.addedEndpoint)
        #expect(!own.theirs && !own.changed && own.memberOf["proxy"] == false)
        own.memberOf["proxy"] = true
        #expect(own.changed)
        await own.run(writesConfig: true) { _ in }
        #expect(own.error == nil && !own.changed)
        let ops = try written(kernel)
        #expect(brief(ops) == ["upsert groups proxy"])
        #expect(ops[0]["value"]?["members"]?.arrayValue == [.string(SampleKernel.addedNode), .string("wg")])

        let removal = try #require(EndpointEditor(store: store, endpoint: "wg").removal)
        await removal.prepare()
        #expect(removal.error == nil)
        #expect(await removal.remove())
        #expect(brief(try written(kernel)) == ["remove endpoints wg"])
    }

    /// One that lost its name to the other device's opens as it is in the file.
    @Test func aLeftOutEndpointCanBeRemoved() async throws {
        let kernel = SampleKernel()
        kernel.showPhone(host: .connected)
        kernel.showFollow(.current)
        var status = try #require(kernel.response(Methods.followStatus.name, as: FollowStatus.self))
        let left = FollowLeftOut(cause: .nameTaken, kind: .endpoint, name: "wg")
        status.leftOut = [left]
        kernel.respond(Methods.followStatus.name, with: status)
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.follow?.leftOut != nil && store.followed && !store.catalog.isEmpty })
        #expect(EndpointEditor(store: store, endpoint: "wg").theirs)
        let window = WindowModel(store: store)
        window.open(addition: left)
        let editor = try #require(window.adding)
        #expect(!editor.isNew && !editor.theirs && editor.removal != nil && editor.draft.type == "wireguard")
    }

    /// A phone's VPN is off: the files answer.
    @Test func addsWhileNothingRuns() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        let calls = LinkCalls(store: store, offline: kernel) { false }
        store.stopped = calls
        await store.loadStopped()
        #expect(!store.status.isOpen && !store.catalog.isEmpty && !store.endpoints.isEmpty && store.device != nil)
        #expect(await store.addTailscale() == "ts-2")
        #expect(brief(try written(kernel)) == ["upsert endpoints ts-2"])
        let removal = try #require(EndpointEditor(store: store, endpoint: "ts").removal)
        await removal.prepare()
        #expect(removal.error == nil && removal.affectedFlows == nil && !kernel.calls.contains(Methods.configPlan.name))
        #expect(await removal.remove())
    }

    @Test func readsAConfFromTextAndSaysWhatIsWrong() async {
        let store = KernelStore(connection: SampleKernel())
        store.start()
        #expect(await until { !store.catalog.isEmpty })
        let editor = EndpointEditor(store: store, new: "wireguard")
        editor.load(text: "你好")
        #expect(editor.error == "第 1 行读不懂")
        editor.load(text: SampleKernel.wireGuardConf, file: "office.conf")
        #expect(editor.error == nil && editor.draft.name == "office" && editor.problem == nil)
    }
}

@MainActor @Suite struct EndpointRemovalTests {
    private let kernel = SampleKernel()

    private func withDuplicate() throws -> ConfigView {
        var view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        var config = try #require(view.config.objectValue)
        let duplicate: JSONValue = .object(["name": .string("ts-2"), "type": .string("tailscale")])
        config["endpoints"] = .array(Profile.endpoints(view.config) + [duplicate])
        view.config = .object(config)
        view.file.config = view.config
        return view
    }

    /// Turning back before the login takes out what was added, and only that; being closed
    /// does too, once the app is open again.
    @Test(arguments: [false, true])
    func tailscaleWithoutALoginLeavesNothing(closed: Bool) async throws {
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { !store.endpoints.isEmpty && !store.catalog.isEmpty })
        let window = WindowModel(store: store)
        store.window = window
        defer { window.detach() }
        let defaults = try #require(UserDefaults(suiteName: "tailscale-setup-\(UUID().uuidString)"))
        window.tailscaleSetup.remember(in: defaults)
        #expect(window.tailscaleSetup.pending == nil)
        kernel.respond(Methods.tailscaleStatus.name, with: [
            TailscaleStatus(name: "ts", state: .running),
            TailscaleStatus(loginUrl: "https://login.tailscale.com/a/1", name: "ts-2", state: .needsLogin),
        ])
        let adding = window.tailscaleSetup
        _ = await adding.login()
        #expect(adding.pending == "ts-2" && defaults.string(forKey: "tailscale.pending") == "ts-2")
        kernel.respond(Methods.configGet.name, with: try withDuplicate())
        await store.loadConfig()
        // Another click goes on with the same one.
        #expect(await adding.login()?.host() == "login.tailscale.com")
        let writes = { kernel.calls.filter { $0 == Methods.configWrite.name }.count }
        #expect(writes() == 1)
        let before = writes()
        let next = closed ? WindowModel(store: store) : window
        if closed {
            store.window = next
            next.tailscaleSetup.remember(in: defaults)
            next.tailscaleSetup.settle()
        } else {
            await adding.leave()
        }
        #expect(await until { writes() == before + 1 })
        let sent = try #require(kernel.sent.last { $0.method == Methods.configWrite.name })
        let patch = try #require(try JSONDecoder().decode(WritePatch.self, from: Data(sent.params.utf8)).patch)
        #expect(try JSONDecoder().decode([[String: String]].self, from: Data(patch.utf8)) ==
            [["op": "remove", "section": "endpoints", "name": "ts-2"]])
        // The store may still show it for a moment; asking anew starts afresh.
        #expect(await until { next.tailscaleSetup.pending == nil })
        #expect(!next.tailscaleSetup.waiting && defaults.string(forKey: "tailscale.pending") == nil)
    }

    @Test func tailscaleTakenOutElsewhereIsForgotten() async throws {
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { !store.endpoints.isEmpty && store.configPath != nil })
        let window = WindowModel(store: store)
        let defaults = try #require(UserDefaults(suiteName: "tailscale-setup-\(UUID().uuidString)"))
        defaults.set("gone", forKey: "tailscale.pending")
        window.tailscaleSetup.remember(in: defaults)
        #expect(!window.tailscaleSetup.waiting)
        window.tailscaleSetup.settle()
        #expect(window.tailscaleSetup.pending == nil && defaults.string(forKey: "tailscale.pending") == nil)
        #expect(!kernel.calls.contains(Methods.configWrite.name))
    }

    /// The app opened again hears the states before it has the configuration.
    @Test func tailscaleWaitsForTheConfigurationBeforeItGoes() async throws {
        kernel.respond(Methods.configGet.name, with: try withDuplicate())
        kernel.respond(Methods.tailscaleStatus.name, with: [TailscaleStatus(name: "ts-2", state: .needsLogin)])
        let store = KernelStore(connection: kernel)
        let window = WindowModel(store: store)
        let defaults = try #require(UserDefaults(suiteName: "tailscale-setup-\(UUID().uuidString)"))
        defaults.set("ts-2", forKey: "tailscale.pending")
        window.tailscaleSetup.remember(in: defaults)
        await store.refreshTailscale()
        #expect(store.tailscale.count == 1 && store.configPath == nil)
        window.tailscaleSetup.settle()
        try await Task.sleep(for: .milliseconds(50))
        #expect(window.tailscaleSetup.pending == "ts-2")
        store.start()
        #expect(await until { store.configPath != nil && !store.catalog.isEmpty })
        window.tailscaleSetup.settle()
        #expect(await until { kernel.calls.contains(Methods.configWrite.name) })
        #expect(await until { window.tailscaleSetup.pending == nil })
    }

    /// Once logged in, and one there was before, stay.
    @Test func tailscaleStaysOnceLoggedIn() async throws {
        kernel.respond(Methods.configGet.name, with: try withDuplicate())
        kernel.respond(Methods.tailscaleStatus.name, with: [TailscaleStatus(name: "ts", state: .needsLogin), TailscaleStatus(name: "ts-2", state: .needsApproval)])
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.endpoints.count == 3 && store.tailscale.count == 2 })
        let window = WindowModel(store: store)
        let defaults = try #require(UserDefaults(suiteName: "tailscale-setup-\(UUID().uuidString)"))
        defaults.set("ts-2", forKey: "tailscale.pending")
        window.tailscaleSetup.remember(in: defaults)
        window.tailscaleSetup.settle()
        #expect(window.tailscaleSetup.pending == nil && defaults.string(forKey: "tailscale.pending") == nil)
        #expect(await window.tailscaleSetup.login(reusing: true) == nil)
        #expect(window.tailscaleSetup.pending == nil && window.tailscalePage.loggingIn == "ts")
        await window.tailscaleSetup.leave()
        #expect(!kernel.calls.contains(Methods.configWrite.name))
    }

    @Test(arguments: ["ts", "ts-2"])
    func reviewAndRemoveOnlyTheClickedEndpoint(showing: String) async throws {
        let original = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        kernel.respond(Methods.configGet.name, with: try withDuplicate())
        let store = KernelStore(connection: kernel)
        await store.loadConfig()
        let window = WindowModel(store: store)
        store.window = window
        defer { window.detach() }
        window.open(endpoint: showing)
        window.tailscalePage.search = "nas"
        window.tailscalePage.loggingIn = "ts-2"
        let removal = try #require(EndpointEditor(store: store, endpoint: "ts-2").removal)
        await removal.prepare()
        #expect(removal.affectedFlows == 0)
        #expect(!kernel.calls.contains(Methods.configWrite.name))
        let request = try #require(kernel.sent.last { $0.method == Methods.configPlan.name })
        let plan = try JSONDecoder().decode(PlanRequest.self, from: Data(request.params.utf8))
        #expect(plan.target == .write)
        kernel.respond(Methods.configGet.name, with: original)
        #expect(await removal.remove())
        #expect(!(await removal.remove()))
        let writes = kernel.sent.filter { $0.method == Methods.configWrite.name }
        #expect(writes.count == 1)
        let write = try JSONDecoder().decode(WritePatch.self, from: Data(try #require(writes.first).params.utf8))
        let patch = try #require(write.patch)
        #expect(plan.variant == .patch(patch))
        #expect(write.baseGeneration == original.generation && write.basePath == original.file.path)
        #expect(write.connectionPolicy == .preserve)
        #expect(try JSONDecoder().decode([[String: String]].self, from: Data(patch.utf8)) ==
            [["op": "remove", "section": "endpoints", "name": "ts-2"]])
        #expect(!kernel.calls.contains(Methods.deviceSet.name))
        #expect(window.shownEndpoint == "ts" && window.tailscalePage.loggingIn == nil)
        #expect(window.tailscalePage.search == (showing == "ts" ? "nas" : ""))
        kernel.showNoEndpoints()
        await store.loadConfig()
        #expect(window.page == .overview && window.shownEndpoint == nil)
    }

    @Test func cannotRemoveAReferencedOrReplacedEndpoint() async throws {
        let store = KernelStore(connection: kernel)
        await store.loadConfig()
        let removal = try #require(EndpointEditor(store: store, endpoint: "wg").removal)
        var view = try #require(kernel.response(Methods.configGet.name, as: ConfigView.self))
        var config = try #require(view.config.objectValue)
        config["groups"] = .array([.object(["name": .string("work"), "members": .array([.string("wg"), .string("direct")])])])
        view.config = .object(config)
        kernel.respond(Methods.configGet.name, with: view)
        await removal.prepare()
        #expect(removal.error?.contains("work") == true)
        #expect(!(await removal.remove()))
        kernel.showNoEndpoints()
        await removal.prepare()
        #expect(removal.affectedFlows == nil && removal.error != nil)
        #expect(!(await removal.remove()))
        #expect(!kernel.calls.contains(Methods.configPlan.name) && !kernel.calls.contains(Methods.configWrite.name))
    }

    @Test func stalePreviewOrInvalidatedOverlayStopsTheWrite() async throws {
        let store = KernelStore(connection: kernel)
        await store.loadConfig()
        let removal = try #require(EndpointEditor(store: store, endpoint: "ts").removal)
        var plan = try #require(kernel.response(Methods.configPlan.name, as: Preview.self))
        plan.baseGeneration += 1
        kernel.respond(Methods.configPlan.name, with: plan)
        await removal.prepare()
        #expect(!(await removal.remove()))
        plan.baseGeneration -= 1
        plan.invalidated = [Invalidation(id: 1, reason: "target removed")]
        kernel.respond(Methods.configPlan.name, with: plan)
        await removal.prepare()
        #expect(!(await removal.remove()))
        #expect(!kernel.calls.contains(Methods.configWrite.name))
    }

    @Test func openingADraftDoesNotWriteOrOverwriteANewNamesake() async throws {
        let store = KernelStore(connection: kernel)
        await store.loadConfig()
        let editor = EndpointEditor(store: store, new: EndpointKind.tailscale)
        #expect(editor.draft.name == "ts-2" && editor.removal == nil)
        kernel.respond(Methods.configGet.name, with: try withDuplicate())
        await editor.run(writesConfig: true) { _ in Issue.record("Unexpected overwrite") }
        #expect(editor.error != nil)
        #expect(!kernel.calls.contains(Methods.configWrite.name) && !kernel.calls.contains(Methods.deviceSet.name))
    }

    @Test func localEndpointChangesKeepProviderUpdates() async throws {
        kernel.respond(Methods.managedStatus.name, with: SampleKernel.managed(now: Date()))
        let store = KernelStore(connection: kernel)
        await store.loadManaged()
        await store.loadConfig()
        let editor = EndpointEditor(store: store, new: EndpointKind.tailscale)
        var added: String?
        editor.save { added = $0 }
        try #require(await until { added == "ts-2" })
        kernel.respond(Methods.configGet.name, with: try withDuplicate())
        await store.loadConfig()
        let target = try #require(store.endpoints.first { $0.name == added })
        let removal = EndpointRemoval(store: store, target: target)
        await removal.prepare()
        #expect(await removal.remove())
        #expect(store.isManaged && store.takeoverRequest == nil)
        #expect(!kernel.calls.contains(Methods.configTakeover.name))
    }
}
