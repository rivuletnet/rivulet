import Foundation
import RivuletControl
import RivuletNotify
import Synchronization
import Testing

@testable import RivuletKit
import RivuletViews

/// A device that pairs with a computer, follows its configuration and lets it look.
@MainActor @Suite struct FollowTests {
    private func opened(_ kernel: SampleKernel) async -> KernelStore {
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.status.isOpen && !store.summary.groups.isEmpty && store.links != nil })
        return store
    }

    @Test func onlyAPairingCodeIsOne() {
        let code = SampleKernel.pairingCode
        #expect(DeviceLinks.code("  \(code)\n") == code)
        #expect(DeviceLinks.codeDevice(code) == "书房的 Mac")
        // The name is percent-encoded, not a form's: a plus is itself.
        #expect(DeviceLinks.codeDevice("rivulet://pair?v=1&n=A+B") == "A+B")
        #expect(DeviceLinks.codeDevice("rivulet://pair?v=1") == nil)
        #expect(DeviceLinks.code("https://example.com/sub") == nil)
        #expect(DeviceLinks.code("rivulet://pair?v=1 and more") == nil)
    }

    /// Without a configuration no kernel runs: the embedded one answers.
    @Test func pairsAndFollowsTheFirstConfigurationWithoutAKernel() async throws {
        let kernel = SampleKernel()
        kernel.showPhone()
        let store = KernelStore(connection: kernel)
        let model = JoinModel(calls: LinkCalls(store: store, offline: kernel) { false }, deviceName: "iPhone", follows: true)
        #expect(!model.ready)
        model.edit("https://example.com/sub")
        #expect(model.error?.text == "不是配对码" && !model.ready)
        model.edit("rivulet://pa")
        #expect(model.error == nil && !model.ready)
        model.edit("rivulet://pair?v=1&s=expired&n=Mac")
        model.pair()
        #expect(await until { !model.busy })
        #expect(model.error?.text == "配对码过期了" && model.joined == nil)

        model.edit(SampleKernel.pairingCode)
        #expect(model.error == nil)
        model.pair()
        #expect(await until { model.joined != nil && !model.busy })
        let joined = try #require(model.joined)
        #expect(joined.device.name == "书房的 Mac")
        #expect(joined.profiles.map(\.name) == ["日常", "出差"])
        model.follow(joined.profiles[0])
        #expect(await until { model.followed != nil })
        #expect(model.followed == "日常")
        // Nothing of it went to a kernel that does not run.
        #expect(kernel.calls.isEmpty)
    }

    /// On a computer the running kernel pairs, and a configuration followed is the one shown.
    @Test func aComputerJoinsAnother() async throws {
        let kernel = SampleKernel()
        kernel.showPhone()
        let store = await opened(kernel)
        let window = WindowModel(store: store)
        window.join(follows: true)
        let model = try #require(window.joining)
        model.edit(SampleKernel.pairingCode)
        #expect(model.ready)
        model.pair()
        #expect(await until { model.joined != nil && !model.busy })
        #expect(kernel.calls.contains("link.join"))
        model.follow(try #require(model.joined?.profiles.last))
        #expect(await until { model.followed != nil })
        window.showFollowed()
        #expect(window.joining == nil && window.page == .config)
        #expect(await until { store.follow?.source.profile == "出差" && store.followed })

        // Later, the device's other configurations without its code.
        let device = try #require(store.links?.devices.first)
        window.follow(from: device)
        let again = try #require(window.joining)
        #expect(await until { again.joined != nil && !again.busy })
        #expect(again.joined?.profiles.map(\.followedBy) == [nil, "出差"])
    }

    /// Two computers that follow each other are paired both ways, and are one device each.
    @Test func aDevicePairedBothWaysIsListedOnce() async throws {
        let kernel = SampleKernel()
        kernel.showComputer()
        let store = await opened(kernel)
        let links = try #require(store.links)
        #expect(links.devices.count(where: { $0.id == SampleKernel.hostID }) == 2)
        let peers = LinkPeer.all(in: links)
        #expect(Set(peers.map(\.id)).count == peers.count)
        let both = try #require(peers.last)
        #expect(both.id == SampleKernel.hostID && both.guest?.follows == "默认" && both.host != nil)
        #expect(peers.dropLast().allSatisfy { $0.host == nil })
        // Away the one way, it is still here the other.
        kernel.showComputer(.unreachable)
        #expect(await until { store.links.map { LinkPeer.all(in: $0).last?.host?.state == .lost } == true })
        #expect(LinkPeer.all(in: try #require(store.links)).last?.device.state == .connected)
    }

    /// Only the app is kept from the local network, not the running kernel in the extension.
    @Test func saysWhenTheSystemKeepsItFromTheLocalNetwork() async {
        let kernel = SampleKernel()
        kernel.showPhone()
        var asked: [String] = []
        func model(_ store: KernelStore) -> JoinModel {
            JoinModel(calls: LinkCalls(store: store, offline: kernel) { true }, deviceName: "iPhone", code: "rivulet://pair?v=1&s=away&n=Mac", follows: true) {
                asked.append($0)
                return true
            }
        }
        let on = model(await opened(kernel))
        on.pair()
        #expect(await until { on.error != nil && !on.busy })
        #expect(on.error?.text == "连不上 Mac" && !on.localNetworkDenied && asked.isEmpty)
        let off = model(KernelStore(connection: SampleKernel()))
        off.pair()
        #expect(await until { off.error != nil && !off.busy })
        #expect(off.error?.text == "连不上 Mac" && off.localNetworkDenied && asked.count == 1)
        off.edit(SampleKernel.pairingCode)
        #expect(!off.localNetworkDenied)
        // Paired all the same, as through Tailscale.
        off.pair()
        #expect(await until { off.joined != nil })
        #expect(!off.localNetworkDenied && asked.count == 2)
    }

    @Test func readsWhereTheCodeIsShown() {
        let address = DeviceLinks.codeAddress("rivulet://pair?v=1&k=a&p=9443&a=192.0.2.10,mac.local&n=x")
        #expect(address?.host == "192.0.2.10" && address?.port == 9443)
        #expect(DeviceLinks.codeAddress("rivulet://pair?v=1&a=2001:db8::10")?.port == 27843)
        #expect(DeviceLinks.codeAddress("rivulet://pair?v=1&t=100.64.0.1") == nil)
    }

    @Test func theCameraGoesOnUntilItReadsAPairingCode() {
        let kernel = SampleKernel()
        let model = JoinModel(calls: LinkCalls(store: KernelStore(connection: kernel), offline: kernel) { false }, deviceName: "iPhone", follows: true)
        model.camera(false)
        #expect(model.cameraRefused && !model.scanning)
        model.camera(true)
        model.scanned("https://example.com")
        #expect(model.scanning && model.error?.text == "不是配对码")
        model.scanned(SampleKernel.pairingCode)
        #expect(!model.scanning && model.error == nil && model.validCode == SampleKernel.pairingCode)
        // A frame that comes late changes nothing.
        model.scanned("rivulet://pair?v=1&n=other")
        #expect(model.validCode == SampleKernel.pairingCode)
    }

    /// The embedded kernel's answers, counted: they change files the running one writes too.
    private final class Embedded: OfflineLinks, @unchecked Sendable {
        private let asked = Mutex(0)
        var count: Int { asked.withLock { $0 } }
        func answer(_ method: String, _ params: String) throws -> String {
            asked.withLock { $0 += 1 }
            return #"{"jsonrpc":"2.0","id":1,"result":{"devices":[]}}"#
        }
        func profileNames() throws -> [String] { [] }
    }

    @Test func aKernelThatIsStartingIsWaitedFor() async throws {
        let kernel = SampleKernel()
        kernel.showPhone(host: .connected)
        let store = KernelStore(connection: kernel)
        let embedded = Embedded()
        var running: Bool?
        let calls = LinkCalls(store: store, offline: embedded) { running }
        async let first = calls.call(Methods.linkStatus, Empty())
        try await Task.sleep(for: .milliseconds(150))
        running = true
        try await Task.sleep(for: .milliseconds(150))
        store.start()
        #expect(try await first.devices.count == 1 && embedded.count == 0)
        running = false
        #expect(try await calls.call(Methods.linkStatus, Empty()).devices.isEmpty && embedded.count == 1)
    }

    @Test func aNameThatIsTakenHereGetsAnother() async throws {
        let kernel = SampleKernel()
        kernel.showPhone(host: .connected)
        kernel.respond(Methods.profileList.name, with: [ProfileInfo(current: true, name: "日常")])
        let store = await opened(kernel)
        let calls = LinkCalls(store: store, offline: kernel) { true }
        let device = try #require(store.links?.devices.first)
        #expect(try await calls.follow(device, "日常") == "日常 2")
        let sent = try #require(kernel.sent.last { $0.method == "follow.start" }?.params)
        #expect(sent.contains(#""select":true"#) && sent.contains(#""profile":"日常""#))
        // 默认 is this device's own, and says nothing about a followed one.
        #expect(try await calls.follow(device, "默认") == "书房的 Mac")
    }

    /// A computer that is off, or removed this phone while it was away, is only out of reach;
    /// a phone that is may as well be asleep.
    @Test func aDeviceOutOfReachIsSaidByWhatItIs() {
        func words(_ role: LinkRole, _ state: LinkState) -> Obstacle? {
            DeviceLinks.problem(LinkedDevice(id: "x", name: "甲", pairedAtMs: 0, platform: .macos, role: role, state: state))
        }
        #expect(words(.host, .lost) == Obstacle("连不上 甲", next: "看看 甲 是不是开着、连着网，Rivulet 在运行"))
        #expect(words(.host, .removed) == Obstacle("甲 移除了这台设备", next: TextTable.text(.next, "link.removed", ["device": "甲"])))
        #expect(words(.guest, .removed)?.next == TextTable.text(.next, "link.removed/guest", ["device": "甲"]))
        #expect(words(.guest, .lost)?.text.contains("睡着了") == true)
    }

    @Test func eachStateSaysWhyTheNewestIsNotInUse() async {
        let kernel = SampleKernel()
        kernel.showPhone(host: .connected)
        let store = await opened(kernel)
        var said: [SampleKernel.FollowCase: String] = [:]
        for c in SampleKernel.FollowCase.allCases {
            kernel.showFollow(c)
            #expect(await until { store.follow?.state.rawValue == c.rawValue })
            said[c] = store.follow.flatMap { DeviceLinks.problem($0)?.text }
        }
        #expect(said == [
            .waiting: "等待第一次同步", .unreachable: "连不上 书房的 Mac", .refused: "引用的文件读不到 · rules/work.json",
            .gone: "对方没有配置 日常 了", .unpaired: "书房的 Mac 移除了这台设备",
        ])
        #expect(DeviceLinks.quiet(.unreachable) && !DeviceLinks.quiet(.refused))
        kernel.showFollow(.refused)
        #expect(await until { store.follow?.leftOut != nil })
        #expect(store.follow?.leftOut?.map(DeviceLinks.leftOut) == ["名字和对方的重复", "名字和对方的重复", "对方没有组 work 了"])
    }

    @Test func stoppingMakesItThisDevicesOwn() async {
        let kernel = SampleKernel()
        kernel.showPhone(host: .connected)
        kernel.showFollow(.current)
        let store = await opened(kernel)
        #expect(await until { store.follow != nil && store.followed })
        #expect(store.editable(SampleKernel.addedNode) && !store.editable("tokyo-naive"))
        store.stopFollowing("日常")
        #expect(await until { !store.followBusy })
        #expect(store.follow == nil && !store.followed && store.editable("tokyo-naive"))
        #expect(kernel.sent.contains { $0.method == "follow.stop" && $0.params.contains("日常") })
    }

    private func brief(_ ops: [JSONValue]) -> [String] {
        ops.map { op in ["op", "section", "name"].compactMap { op[$0]?.stringValue }.joined(separator: " ") }
    }

    @Test func aNodeAddedIsAllThatIsWritten() async throws {
        let kernel = SampleKernel()
        kernel.showPhone(host: .connected)
        kernel.showFollow(.current)
        let store = await opened(kernel)
        #expect(await until { store.followed })
        let nodes = NodesModel(store: store)
        await nodes.load()
        nodes.beginNewNode(template: SampleKernel.addedNode)
        nodes.editing?.value["name"] = .string("mine")
        nodes.editing?.memberOf = ["proxy": true, "udp": true]
        let edit = try #require(nodes.editing)
        let ops = try #require(nodes.change(edit)?.write)
        #expect(brief(ops) == ["upsert nodes mine", "upsert groups proxy", "upsert groups udp"])
        #expect(ops[1]["value"]?["members"]?.arrayValue == [.string(SampleKernel.addedNode), .string("mine")])
        #expect(ops[2]["value"]?.objectValue?.keys.sorted() == ["members", "name"])

        // A subscription goes into a group that only the other device's file has.
        let adding = await ImportModel.adding(to: store)
        adding.input = "https://example.com/s"
        adding.previewInput()
        try #require(await until { adding.preview != nil && !adding.busy })
        #expect(adding.groupChoices.contains("udp"))
        adding.group = "udp"
        #expect(await adding.applied())
        let source = try #require(adding.source)
        #expect(brief(try written(kernel)) == ["upsert subscriptions \(source)", "upsert groups udp"])
    }

    private func nodes(_ shown: SampleKernel.FollowCase) async -> (SampleKernel, NodesModel) {
        let kernel = SampleKernel()
        kernel.showPhone(host: .connected)
        kernel.showFollow(shown)
        let store = await opened(kernel)
        #expect(await until { store.followed && store.follow != nil })
        return (kernel, NodesModel(store: store))
    }

    private func written(_ kernel: SampleKernel) throws -> [JSONValue] {
        let sent = try #require(kernel.sent.last { $0.method == "config.write" }?.params)
        let patch = try #require(JSONDecoder().decode(JSONValue.self, from: Data(sent.utf8))["patch"]?.stringValue)
        return try JSONDecoder().decode([JSONValue].self, from: Data(patch.utf8))
    }

    /// The groups are the Mac's and have no editor here: the subscription says which take it.
    @Test func aSubscriptionAddedHereGoesIntoAGroupInItsSettings() async throws {
        let (kernel, nodes) = await nodes(.current)
        await nodes.load()
        nodes.selection = "airport"
        #expect(nodes.source == "airport" && nodes.sourceGroups("airport") == ["proxy": false, "udp": false])
        nodes.changeSource("airport", groups: ["proxy": false, "udp": true])
        #expect(nodes.inspectorDirty)
        nodes.changeSource("airport", groups: ["proxy": false, "udp": false])
        #expect(!nodes.inspectorDirty)
        // With a new name, by that.
        var draft = nodes.sourceDraft("airport")
        draft["name"] = .string("spare")
        nodes.changeSource("airport", to: draft)
        nodes.changeSource("airport", groups: ["proxy": true, "udp": false])
        #expect(nodes.sourceDraft("airport") == draft)
        nodes.saveSource("airport", value: .object(draft))
        #expect(await until { kernel.calls.contains("config.write") && !nodes.sourceSaving })
        let ops = try written(kernel)
        try #require(brief(ops) == ["rename subscriptions airport", "upsert groups proxy"])
        #expect(ops[1]["value"].map(Profile.sources) == ["spare"])
        #expect(ops[1]["value"].map(Profile.members) == [SampleKernel.addedNode])
    }

    @Test func ownGroupsAreChosenInTheirEditor() async {
        let kernel = SampleKernel()
        let nodes = NodesModel(store: await opened(kernel))
        await nodes.load()
        #expect(nodes.sourceGroups("airport").isEmpty)
    }

    /// What the Mac has by the same name is what is in effect; it opens nowhere.
    @Test func aNodeWhoseNameIsTakenOpensAsAddedHere() async throws {
        let (kernel, nodes) = await nodes(.refused)
        let store = nodes.store
        let left = try #require(store.follow?.leftOut)
        #expect(!store.editable(SampleKernel.takenNode) && !store.editable("airport") && store.editable(SampleKernel.addedNode))
        // Before the configuration is read, as from another page.
        nodes.openAddition(left[0])
        #expect(nodes.editing == nil)
        await nodes.load()
        var edit = try #require(nodes.editing)
        #expect(edit.original == SampleKernel.takenNode && edit.value["server"] == .string("mine.example.net"))
        // The Mac's is in `proxy`, this one in none.
        #expect(edit.memberOf == ["proxy": false, "udp": false])
        #expect(nodes.withoutEffect(SampleKernel.takenNode) && nodes.deleteProblem(SampleKernel.takenNode).isEmpty)
        #expect(nodes.deleteMessage(SampleKernel.takenNode) == "")

        edit.value["name"] = .string("tokyo-naive")
        #expect(nodes.problem(edit) != nil)
        edit.value["name"] = .string("mine")
        edit.memberOf["udp"] = true
        nodes.editing = edit
        #expect(nodes.problem(edit) == nil)
        nodes.reopenAfterSave = false
        nodes.commit(.write)
        #expect(await until { kernel.calls.contains("config.write") && !nodes.committing })
        let ops = try written(kernel)
        try #require(brief(ops) == ["rename nodes hk-naive", "upsert groups udp"])
        #expect(ops[1]["value"]?["members"] == .array([.string("mine")]))
    }

    @Test func aNodeWhoseGroupIsGoneIsTakenOutOfIt() async throws {
        let (_, nodes) = await nodes(.refused)
        await nodes.load()
        nodes.openAddition(try #require(nodes.store.follow?.leftOut?.last))
        var edit = try #require(nodes.editing)
        #expect(edit.memberOf == ["proxy": true, "udp": false, "work": true])
        #expect(!nodes.withoutEffect(SampleKernel.addedNode))
        edit.memberOf["work"] = false
        edit.memberOf["udp"] = true
        let ops = try #require(nodes.change(edit)?.write)
        try #require(brief(ops) == ["upsert nodes us-naive", "upsert groups udp", "upsert groups work"])
        #expect(ops[2]["value"]?.objectValue?.keys.sorted() == ["name"])
    }

    @Test func aSubscriptionWhoseNameIsTakenOpensAsAddedHere() async throws {
        let (kernel, nodes) = await nodes(.refused)
        await nodes.load()
        nodes.openAddition(try #require(nodes.store.follow?.leftOut?[1]))
        #expect(nodes.ownSource == "airport" && nodes.source == "airport" && nodes.sourceTab == .settings)
        var draft = nodes.sourceDraft("airport")
        #expect(draft["url"] == .string("https://mine.example.net/sub"))
        // The Mac's own, opened from the list, is not this one.
        nodes.selection = nil
        nodes.selection = "airport"
        #expect(nodes.ownSource == nil && nodes.source == "airport")

        nodes.openAddition(try #require(nodes.store.follow?.leftOut?[1]))
        draft["name"] = .string("spare")
        nodes.changeSource("airport", to: draft)
        nodes.saveSource("airport", value: .object(draft))
        #expect(await until { kernel.calls.contains("config.write") && !nodes.sourceSaving })
        #expect(brief(try written(kernel)) == ["rename subscriptions airport"])
        #expect(nodes.selection == nil && nodes.sourceError == nil)
    }

    @Test func aSubscriptionsNodesShowTheirProtocol() async {
        let (_, nodes) = await nodes(.current)
        #expect(await until { nodes.store.runtime != nil })
        #expect(NodePresentation.subtitle("airport/HK 01", in: nodes.store) == "Trojan")
    }

    @Test func theListSaysWhichDeviceRemovedThisOne() {
        let now = Date()
        func caption(_ state: LinkState) -> String {
            DeviceLinks.caption(SampleKernel.host(state, now: now), now: now)
        }
        #expect(caption(.removed) == "书房的 Mac 移除了这台设备")
        #expect(caption(.connected) == "已连接 · 局域网" && caption(.lost) == "未连接 · 5 小时前" && caption(.idle) == "5 小时前连过")
    }

    @Test func onlyWhatWasAddedIsInTheFile() throws {
        let file = try JSONDecoder().decode(JSONValue.self, from: Data("""
            {"follow":{"device":"m","profile":"日常"},"nodes":[{"name":"mine","type":"socks"}],"subscriptions":[{"name":"sub"}],
             "groups":[{"name":"proxy","members":["mine"]},{"members":["mine",{"subscription":"sub"}],"name":"udp"}]}
            """.utf8))
        #expect(FollowedFile.follows(file) && FollowedFile.added(file) == ["mine", "sub"])
        // Out of a group: it is sent with its name alone, and the kernel, which lets nobody
        // remove a group of the other device, drops the entry.
        let out = FollowedFile.save(Profile.nodes(file)[0], original: "mine", memberOf: ["proxy": false], in: file)
        #expect(brief(out).last == "upsert groups proxy")
        #expect(out.last?["value"]?.objectValue?.keys.sorted() == ["name"])
        #expect(brief(FollowedFile.remove("mine", in: file)) == ["remove nodes mine"])
        #expect(brief(FollowedFile.remove("sub", in: file)) == ["remove subscriptions sub"])
        #expect(brief(FollowedFile.addSource("new", url: "https://example.com/s", into: "proxy", in: file)) == ["upsert subscriptions new", "upsert groups proxy"])
        // Its own group is made by the kernel.
        #expect(brief(FollowedFile.addSource("new", url: "https://example.com/s", into: "new", in: file)) == ["upsert subscriptions new"])
        let list = ImportPlan.Nodes.list([.object(["name": .string("mine"), "type": .string("socks")])])
        #expect(brief(FollowedFile.addNodes(list, into: "proxy", taken: ["mine"], in: file)) == ["upsert nodes mine-2", "upsert groups proxy"])
    }

    @Test func whoLooksAtThisDeviceIsTold() async throws {
        let kernel = SampleKernel()
        kernel.showPhone(host: .connected)
        let store = await opened(kernel)
        let model = DevicesModel(calls: LinkCalls(store: store, offline: kernel) { true })
        await model.load()
        let id = try #require(model.devices?.first?.id)
        func told() -> DeviceActivity.Item? { DeviceActivity(store: store, report: nil).notices.first { $0.id == "device_viewing:\(id)" } }
        #expect(told() == nil && model.summary(now: Date()) == "1")

        // Letting it look is no news, that it looks is.
        await model.allow(.look, id, true).value
        #expect(model.device(id)?.access != nil)
        #expect(told() == nil && model.summary(now: Date()) == "本机允许接入")
        let item = AttentionItem(
            payload: .deviceViewing(AttentionDeviceViewing(device: id, name: "书房的 Mac")), conclusionLevel: .passing, key: "device_viewing:\(id)", level: .notice, sinceMs: 1, text: "device_viewing", updatedMs: 1)
        kernel.push(.attentionRaised(item))
        #expect(await until { told() != nil })
        let open = try #require(told())
        #expect(open.attention.text == "正在查看这台设备" && open.attention.detail == "书房的 Mac")
        #expect(open.attention.actions == [.stopAccess(id)] && open.target == .openDevice(id))
        #expect(DeviceLinks.viewing(store.attention) == [id])
        #expect(NotificationTopic.of(item) == .devices && NotificationTopic.notifies(item) && NotificationLevel.of(item.level) == .passive)

        // It stopped a moment ago: said so, and by what it was seen with, but it does not look now.
        var lately = item
        lately.payload = .deviceViewing(AttentionDeviceViewing(device: id, lookedMs: 60_000, name: "书房的 Mac", viewer: "Rivulet"))
        lately.text = "conclusion.device_viewing/lately"
        kernel.push(.attentionUpdated(lately))
        #expect(await until { told()?.attention.text == "刚才查看过这台设备" })
        #expect(told()?.attention.detail == "书房的 Mac · Rivulet" && DeviceLinks.viewing(store.attention).isEmpty)
        #expect(AttentionWords.of(lately).title() == "书房的 Mac 刚才查看过这台设备")
    }

    /// Without a running kernel too: a phone's VPN need not be on to change who may look.
    @Test func aSwitchTakesAtOnceAndGoesBackWhenRefused() async throws {
        for running in [true, false] {
            let kernel = SampleKernel()
            kernel.showPhone(host: .connected)
            let store = running ? await opened(kernel) : KernelStore(connection: kernel)
            let model = DevicesModel(calls: LinkCalls(store: store, offline: kernel) { running })
            await model.load()
            func device() throws -> LinkedDevice { try #require(model.devices?.first) }
            let id = try device().id
            let on = model.allow(.look, id, true)
            #expect(try model.allows(.look, device()) && device().access == nil)
            await on.value
            #expect(try model.allows(.look, device()) && device().access != nil)

            // Turned back while it was on its way: the last one counts.
            model.allow(.look, id, false)
            await model.allow(.look, id, true).value
            #expect(try model.allows(.look, device()) && device().access != nil)

            kernel.refusesLinks = true
            await model.allow(.look, id, false).value
            #expect(try model.allows(.look, device()))
            #expect(model.refusal(.look, id) == Obstacle("关闭失败：没有权限") && model.refusal(.follow, id) == nil)
            kernel.refusesLinks = false
            await model.allow(.look, id, false).value
            #expect(try !model.allows(.look, device()) && model.refusal == nil)
        }
    }

    /// A command there let it change things too: the row says so, and off and on again here is
    /// only looking, also before the kernel has it.
    @Test func whatACommandAllowedIsShownAndNotBroughtBack() async throws {
        let kernel = SampleKernel()
        let store = await opened(kernel)
        let model = DevicesModel(calls: LinkCalls(computer: store))
        await model.load()
        func device() throws -> LinkedDevice { try #require(model.devices?.first) }
        let id = try device().id
        #expect(try model.allowance(device()) == nil)
        kernel.changeLink(id) { $0.access = LinkAccess(manage: true) }
        #expect(await until { (try? model.allowance(device())) == "允许接入和管理" })
        #expect(try model.allows(.look, device()))
        let off = model.allow(.look, id, false)
        #expect(try model.allowance(device()) == nil)
        await off.value
        await model.allow(.look, id, true).value
        #expect(try model.allowance(device()) == "允许接入")

        // Faster than the kernel answers.
        kernel.changeLink(id) { $0.access = LinkAccess(manage: true) }
        #expect(await until { (try? model.allowance(device())) == "允许接入和管理" })
        model.allow(.look, id, false)
        let on = model.allow(.look, id, true)
        #expect(try model.allowance(device()) == "允许接入")
        await on.value
        #expect(try model.allowance(device()) == "允许接入")
    }

    /// Pairing for its own sake asks for no configuration, and following has to be allowed there.
    @Test func pairingAloneIsNotFollowing() async throws {
        let kernel = SampleKernel()
        kernel.showPhone()
        let store = await opened(kernel)
        let window = WindowModel(store: store)
        window.join(follows: false)
        let model = try #require(window.joining)
        model.edit(SampleKernel.pairingCode)
        model.pair()
        #expect(await until { model.joined != nil && !model.busy })
        #expect(kernel.sent.last { $0.method == "link.join" }?.params.contains(#""follow":false"#) == true)
        #expect(model.joined?.profiles.isEmpty == true)
        window.showPaired()
        #expect(window.joining == nil && window.page == .settings && window.settingsPane == .devices)

        window.follow(from: try #require(store.links?.devices.first))
        let choosing = try #require(window.joining)
        #expect(await until { choosing.error != nil && !choosing.busy })
        #expect(choosing.error == Obstacle("书房的 Mac 没有打开允许跟随", next: TextTable.text(.next, "follow.not_allowed", ["device": "书房的 Mac", "here_word": "'Mac mini'"])))
    }

    @Test func namesFitAFile() {
        #expect(ImportPlan.profileName("家/里:用", taken: []) == "家里用")
        #expect(ImportPlan.profileName("默认", taken: []) == "导入的配置")
        #expect(ImportPlan.profileName(".x", taken: ["x"]) == "x 2")
        #expect(ImportPlan.profileName("日常 副本", taken: ["日常", "日常 副本"]) == "日常 副本 2")
    }
}
