import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// Configurations given away and taken: the kernel's lines, the devices nearby, and what comes
/// sealed.
@MainActor @Suite struct ShareTests {
    /// A link whose other end is the test.
    final class Line: NearbyLink, @unchecked Sendable {
        let events: AsyncStream<NearbyEvent>
        let push: AsyncStream<NearbyEvent>.Continuation
        private let lock = NSLock()
        private var _told: [NearbyCommand] = []
        private var _ended = false
        var told: [NearbyCommand] { lock.withLock { _told } }
        var ended: Bool { lock.withLock { _ended } }

        init() { (events, push) = AsyncStream.makeStream() }
        func tell(_ command: NearbyCommand) { lock.withLock { _told.append(command) } }
        func end() {
            lock.withLock { _ended = true }
            push.finish()
        }
    }

    final class Backend: ShareBackend, @unchecked Sendable {
        private let lock = NSLock()
        private var _lines: [Line] = []
        var lines: [Line] { lock.withLock { _lines } }
        let sample = SampleShare(.alone)

        func seal(_ given: ShareOpened) async throws -> ShareSealed { try await sample.seal(given) }
        func open(_ text: String, passphrase: String) async throws -> ShareOpened { try await sample.open(text, passphrase: passphrase) }
        func nearby(as name: String) -> (any NearbyLink)? {
            let line = Line()
            lock.withLock { _lines.append(line) }
            return line
        }
    }

    let backend = Backend()
    let sharing: Sharing
    let door = UUID()
    let given = ShareOpened(name: "日常", text: "{}")
    let phone = NearbyDevice(id: "a", name: "iPhone", platform: .ios), mac = NearbyDevice(id: "b", name: "Mac", platform: .macos)

    init() {
        sharing = Sharing(backend: backend, name: "这台")
    }

    private func wait(_ what: @MainActor () -> Bool) async {
        for _ in 0..<200 where !what() { try? await Task.sleep(for: .milliseconds(10)) }
        #expect(what())
    }

    /// The lines of docs/reference/control.md.
    @Test func readsTheKernelsLines() throws {
        func event(_ line: String) -> NearbyEvent? { NearbyEvent(line: Data(line.utf8)) }
        #expect(event(#"{"event":"devices","devices":[{"id":"x","name":"iPhone","platform":"ios"},{"id":"y","name":"?","platform":"other"}]}"#)
            == .devices([NearbyDevice(id: "x", name: "iPhone", platform: .ios), NearbyDevice(id: "y", name: "?", platform: .unknown("other"))]))
        #expect(event(#"{"event":"trouble","trouble":"denied"}"#) == .trouble(.denied))
        #expect(event(#"{"event":"trouble","trouble":null}"#) == .trouble(nil))
        #expect(event(#"{"event":"waiting","digits":"0821"}"#) == .waiting(digits: "0821"))
        #expect(event(#"{"event":"declined"}"#) == .declined && event(#"{"event":"sent"}"#) == .sent)
        #expect(event(#"{"event":"failed","why":"busy"}"#) == .failed(.busy))
        #expect(event(#"{"event":"offered","offer":"o","device":"Mac","platform":"macos","name":"日常","digits":"4821"}"#)
            == .offered(NearbyOffer(offer: "o", device: "Mac", platform: .macos, name: "日常", digits: "4821")))
        #expect(event(#"{"event":"withdrawn","offer":"o"}"#) == .withdrawn(offer: "o"))
        #expect(event(#"{"event":"received","offer":"o","name":"日常","text":"{}"}"#) == .received(offer: "o", given))
        #expect(event(#"{"event":"of a newer version"}"#) == nil && event("") == nil)
    }

    @Test func writesLinesTheKernelReads() throws {
        func fields(_ command: NearbyCommand) throws -> [String: JSONValue]? {
            #expect(!command.line.contains(UInt8(ascii: "\n")))
            return try JSONDecoder().decode(JSONValue.self, from: command.line).objectValue
        }
        for (command, name) in [(NearbyCommand.show, "show"), (.hide, "hide"), (.look, "look"), (.rest, "rest"), (.cancel, "cancel")] {
            #expect(try fields(command) == ["do": .string(name)])
        }
        let long = ShareOpened(name: "日常", text: "{\n}")
        #expect(try fields(.send(to: "a", long)) == ["do": .string("send"), "to": .string("a"), "name": .string("日常"), "text": .string("{\n}")])
        #expect(try fields(.answer(offer: "o", accept: true)) == ["do": .string("answer"), "offer": .string("o"), "accept": .bool(true)])
    }

    @Test func aQuestionNamesWhoAndWhat() {
        func title(_ device: String, _ name: String) -> String { NearbyOffer(offer: "o", device: device, platform: .ios, name: name, digits: "4821").title }
        #expect(title("iPhone", "日常") == "iPhone 想分享「日常」给你")
        #expect(title("客厅的电脑", "") == "客厅的电脑想分享一份配置给你")
    }

    /// The system refuses while it still asks about the local network, or until the settings say
    /// otherwise: back at the app it is tried again, and only then.
    @Test func aRefusedNetworkIsTriedAgain() async {
        sharing.setActive(true)
        sharing.look(true)
        sharing.tryAgain()
        #expect(backend.lines.count == 1)
        backend.lines[0].push.yield(.trouble(.denied))
        await wait { sharing.trouble == .denied }
        // Another page that opens meanwhile says so too.
        sharing.receive(door, true)
        #expect(sharing.trouble == .denied && !sharing.visible && backend.lines.count == 1)
        sharing.tryAgain()
        #expect(backend.lines[0].ended && backend.lines.map(\.told).last == [.show, .look])
        #expect(sharing.trouble == nil && sharing.visible)
        backend.lines[1].push.yield(.devices([phone]))
        await wait { sharing.devices == [phone] }
    }

    /// Others see this device while a page that takes a configuration in is open in front of the
    /// user, and nothing is on the network otherwise.
    @Test func isSeenOnlyWhereOneIsTakenIn() async {
        sharing.setActive(true)
        #expect(backend.lines.isEmpty && !sharing.visible)
        sharing.receive(door, true)
        #expect(backend.lines.map(\.told) == [[.show]] && sharing.visible)
        // One page can come before the other has gone.
        let next = UUID()
        sharing.receive(next, true)
        sharing.receive(door, false)
        #expect(!backend.lines[0].ended && backend.lines[0].told == [.show])
        // Away from the app and back, the page is still open.
        sharing.setActive(false)
        #expect(backend.lines[0].ended && !sharing.visible)
        sharing.setActive(true)
        #expect(backend.lines.count == 2 && backend.lines[1].told == [.show])
        sharing.receive(next, false)
        #expect(backend.lines[1].ended && !sharing.visible)
        // Opened while the app is not in front, it waits.
        sharing.setActive(false)
        sharing.receive(door, true)
        #expect(backend.lines.count == 2)
        // The page of a window that closed is not open when there is a window again.
        sharing.close()
        sharing.setActive(true)
        #expect(backend.lines.count == 2)
    }

    /// The page that gives one away finds the others and is not seen itself.
    @Test func whoGivesIsNotSeen() async {
        sharing.setActive(true)
        sharing.look(true)
        #expect(backend.lines.map(\.told) == [[.look]] && !sharing.visible)
        sharing.look(false)
        #expect(backend.lines[0].ended)
    }

    /// Left while one is on its way, it still arrives; left before the answer, the question goes.
    @Test func leavingWaitsForWhatWasAccepted() async {
        var got: [ShareOpened] = [], missed = 0
        sharing.received = { got.append($0) }
        sharing.missed = { missed += 1 }
        sharing.setActive(true)
        for outcome in [NearbyEvent.received(offer: "o", given), .withdrawn(offer: "o")] {
            sharing.receive(door, true)
            let line = backend.lines.last!
            line.push.yield(.offered(NearbyOffer(offer: "o", device: "iPhone", platform: .ios, name: "日常", digits: "4821")))
            await wait { sharing.offer != nil }
            sharing.answer(true)
            sharing.receive(door, false)
            #expect(!line.ended && line.told == [.show, .answer(offer: "o", accept: true)])
            line.push.yield(outcome)
            await wait { line.ended }
        }
        #expect(got == [given] && missed == 1)
        sharing.receive(door, true)
        backend.lines[2].push.yield(.offered(NearbyOffer(offer: "p", device: "iPhone", platform: .ios, name: "日常", digits: "4821")))
        await wait { sharing.offer != nil }
        sharing.receive(door, false)
        #expect(backend.lines[2].ended && sharing.offer == nil && missed == 1)
    }

    @Test func aDeviceIsAskedAndAnswers() async {
        sharing.setActive(true)
        let page = ShareModel(given, sharing: sharing)
        await page.appear()
        let line = backend.lines[0]
        #expect(line.told == [.look] && page.passphrase == SampleShare.passphrase)
        line.push.yield(.devices([mac, phone]))
        await wait { sharing.devices == [mac, phone] }
        page.tap(phone)
        #expect(sharing.deliveries == ["a": .asking] && line.told.last == .send(to: "a", given))
        line.push.yield(.waiting(digits: "4821"))
        await wait { sharing.deliveries["a"] == .waiting(digits: "4821") }
        // It is not seen for a moment, but still asked.
        line.push.yield(.devices([]))
        await wait { sharing.devices == [phone] }
        page.tap(phone)
        #expect(line.told.last == .cancel && sharing.deliveries.isEmpty)
        line.push.yield(.devices([mac, phone]))
        await wait { sharing.devices == [mac, phone] }
        // Another one takes the place of the one that waits, not of one that answered.
        page.tap(phone)
        page.tap(mac)
        #expect(sharing.deliveries == ["b": .asking])
        line.push.yield(.declined)
        await wait { sharing.deliveries["b"] == .declined }
        page.tap(phone)
        line.push.yield(.failed(.unreachable))
        await wait { sharing.deliveries == ["a": .failed(.unreachable), "b": .declined] }
        page.disappear()
        #expect(line.told.last == .cancel && line.ended && sharing.devices.isEmpty && sharing.deliveries.isEmpty)
    }

    @Test func whatWasAcceptedArrivesOrDoesNot() async {
        var got: [ShareOpened] = [], missed = 0
        sharing.received = { got.append($0) }
        sharing.missed = { missed += 1 }
        sharing.setActive(true)
        sharing.receive(door, true)
        let line = backend.lines[0]
        func offer(_ id: String) async {
            line.push.yield(.offered(NearbyOffer(offer: id, device: "iPhone", platform: .ios, name: "日常", digits: "4821")))
            await wait { sharing.offer?.id == id }
        }
        await offer("1")
        // Taken back before an answer: nothing to say.
        line.push.yield(.withdrawn(offer: "1"))
        await wait { sharing.offer == nil }
        await offer("2")
        sharing.answer(false)
        #expect(line.told.last == .answer(offer: "2", accept: false) && missed == 0)
        await offer("3")
        sharing.answer(true)
        line.push.yield(.withdrawn(offer: "3"))
        await wait { missed == 1 }
        await offer("4")
        sharing.answer(true)
        line.push.yield(.received(offer: "4", given))
        await wait { got == [given] }
        // The app leaves while one is on its way.
        await offer("5")
        sharing.answer(true)
        sharing.setActive(false)
        #expect(missed == 2 && got.count == 1)
    }

    @Test func aLinkThatBreaksIsTroubleUntilThePageOpensAgain() async {
        sharing.setActive(true)
        sharing.look(true)
        backend.lines[0].push.finish()
        await wait { sharing.trouble == .failed }
        sharing.look(false)
        sharing.look(true)
        #expect(sharing.trouble == nil && backend.lines.last?.told == [.look])
    }

    @Test func aLongConfigurationGoesAsAFile() throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        let short = "rivulet-share:abc."
        #expect(try ShareModel.parcel(short, name: "日常", in: folder) == .text("用 Rivulet 打开：复制整段，粘贴到「导入」\n" + short))
        let long = "rivulet-share:" + String(repeating: "a", count: 3000) + "."
        let file = folder.appending(path: "日常.rivulet")
        #expect(try ShareModel.parcel(long, name: "日常", in: folder) == .file(file))
        #expect(try String(contentsOf: file, encoding: .utf8) == long)
    }

    // MARK: Taking one in

    private func store() async -> (SampleKernel, KernelStore, WindowModel) {
        let sample = SampleKernel()
        sample.showProfiles()
        let store = KernelStore(connection: sample)
        store.start()
        await wait { store.status.isOpen && store.info != nil }
        let window = WindowModel(store: store)
        window.sharing = sharing
        return (sample, store, window)
    }

    private func profiles(_ sample: SampleKernel) -> [String] {
        sample.response(Methods.profileList.name, as: [ProfileInfo].self)!.map { $0.name + ($0.current ? "*" : "") }
    }

    @Test func oneFromNearbyIsKeptBesideTheOthers() async {
        let (sample, _, window) = await store()
        await window.keep(given)
        #expect(profiles(sample) == ["日常*", "机场A", "测试", "日常 2"])
        #expect(window.said.word?.text == "已存为「日常 2」" && window.said.word?.undoing == "使用")
        window.said.takeBack()
        await wait { window.said.word?.text == "已导入，正在用「日常 2」" }
        #expect(profiles(sample) == ["日常", "机场A", "测试", "日常 2*"])
        window.said.takeBack()
        await wait { profiles(sample) == ["日常*", "机场A", "测试", "日常 2"] }
        sample.respond(Methods.profileCreate.name, with: RpcError(code: ErrorCode.invalidConfig, message: "no"))
        await window.keep(given)
        #expect(window.said.word?.failed == true && window.said.word?.text.hasPrefix("新建失败：") == true)
    }

    /// The import page it came over goes; one that is at something else stays.
    @Test func theImportPageGoesOnceOneCame() async throws {
        let (_, _, window) = await store()
        window.beginImport()
        await window.keep(given)
        #expect(window.importer == nil)
        window.beginAdding()
        await wait { window.importer != nil }
        await window.keep(given)
        #expect(window.importer != nil)
    }

    @Test func somethingSealedAsksForItsPassphrase() async throws {
        let (sample, _, window) = await store()
        window.beginImport()
        let importer = try #require(window.importer)
        importer.input = "看看这个\n" + SampleShare.sealed(ShareOpened(name: "日常", text: SampleKernel.configText))
        importer.previewInput()
        let ask = try #require(importer.sealed)
        #expect(!importer.canPreview && importer.preview == nil)
        ask.passphrase = "nope"
        importer.previewInput()
        await wait { ask.error == "口令不对" }
        ask.passphrase = SampleShare.passphrase.uppercased()
        #expect(ask.error == nil)
        importer.previewInput()
        await wait { importer.preview != nil }
        #expect(importer.title == "日常")
        importer.apply()
        await wait { importer.done }
        #expect(importer.created == "日常 2" && profiles(sample).last == "日常 2*")
        // Back to the text: nothing is asked any more.
        importer.giveUpSealed()
        #expect(importer.sealed == nil && importer.input.isEmpty)
    }

    @Test func aSharedFileIsReadLikeATextAndSaysWhatItLacks() async throws {
        let (_, _, window) = await store()
        let file = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString + ".rivulet")
        defer { try? FileManager.default.removeItem(at: file) }
        try String(SampleShare.sealed(given).dropLast()).write(to: file, atomically: true, encoding: .utf8)
        window.beginImport()
        let importer = try #require(window.importer)
        importer.previewFile(file)
        let ask = try #require(importer.sealed)
        ask.passphrase = SampleShare.passphrase
        importer.previewInput()
        await wait { ask.error == "内容不完整，请对方重发" }
    }

    /// The program in the app, where it was built: what it seals it opens again, and two of them
    /// are not started here, as the system would ask about the local network.
    /// What the program says arrives while it runs, and it is gone once its input closes.
    @Test func theHelperIsHeardWhileItRuns() async throws {
        let program = FileManager.default.temporaryDirectory.appending(path: "share-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: program) }
        try Data("""
            #!/bin/sh
            while read -r line; do echo '{"event":"trouble","trouble":"denied"}'; done
            """.utf8).write(to: program)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: program.path)
        let link = try #require(HelperShare(program: program.path).nearby(as: "Mac"))
        var events = link.events.makeAsyncIterator()
        for _ in 0..<2 {
            link.tell(.show)
            #expect(await events.next() == .trouble(.denied))
        }
        link.end()
        #expect(await events.next() == nil)
    }

    @Test(.enabled(if: ShareTests.helper != nil)) func theHelperSealsAndOpens() async throws {
        let helper = HelperShare(program: Self.helper!)
        let sealed = try await helper.seal(ShareOpened(name: "-日常", text: "{ // 注释\n}"))
        #expect(ShareSealed.isIn(sealed.text) && sealed.passphrase.count == 14)
        #expect(try await helper.open("看：\n" + sealed.text, passphrase: sealed.passphrase) == ShareOpened(name: "-日常", text: "{ // 注释\n}"))
        for (text, passphrase, why) in [(sealed.text, "x", ShareUnopened.passphrase), (String(sealed.text.dropLast()), sealed.passphrase, .incomplete)] {
            await #expect(throws: why) { try await helper.open(text, passphrase: passphrase) }
        }
    }

    nonisolated static var helper: String? { ProcessInfo.processInfo.environment["RIVULET_KERNEL"] }
}
