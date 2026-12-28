import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// What a coding agent changed: its words, its notice, its notification and putting it back.
@MainActor @Suite struct AgentChangeTests {
    static func change(_ rest: String = #""file":true,"sections":[{"section":"rules","changed":2}]"#, id: UInt64 = 1, at: UInt64 = 1000, undoable: Bool = true)
        -> AgentChange
    {
        let json = #"{"id":\#(id),"actor":"claude-code","since_ms":1000,"at_ms":\#(at),"from_generation":3,"generation":5,"undoable":\#(undoable),\#(rest)}"#
        return try! JSONDecoder().decode(AgentChange.self, from: Data(json.utf8))
    }

    @Test func saysWhoChangedWhat() {
        #expect(AgentChangeText.title(Self.change()) == "Claude Code 改了 2 条规则")
        #expect(AgentChangeText.detail(Self.change()) == nil)
        let both = Self.change(#""file":true,"sections":[{"section":"nodes","changed":1},{"section":"dns","changed":3}],"mode":"global""#)
        #expect(AgentChangeText.title(both) == "Claude Code 改了 1 个节点")
        #expect(AgentChangeText.detail(both) == "改了 DNS · 切到\(ModeText.name("global"))模式")
        let one = Self.change(#""selections":[{"group":"proxy","member":"hk"}]"#)
        #expect(AgentChangeText.title(one) == "Claude Code 把「proxy」换到「hk」")
        // One the kernel took back says why.
        let gone = Self.change(#""taken_back":{"code":"link.change_unconfirmed","params":{"device":"iPhone"}},"sections":[{"section":"rules","changed":1}]"#, undoable: false)
        #expect(AgentChangeText.detail(gone) == "改完和 iPhone 连不上了，已经退回")
        // Only comments changed.
        #expect(AgentChangeText.title(Self.change(#""file":true"#)) == "Claude Code 改了配置文件")
        // An agent the table does not know goes by the name it gave.
        #expect(AgentChangeText.name("my-agent") == "my-agent")
        #expect(AgentChangeText.name(nil) == "Agent")
    }

    @Test func theNoticeUndoesWhatCanBeUndone() {
        #expect(AgentChangeText.notice(Self.change()).actions == [.undoAgent(1)])
        #expect(AgentChangeText.notice(Self.change(undoable: false)).actions == [.openAgentChange(1)])
    }

    @Test func listsTheEntriesThatDiffer() throws {
        func json(_ text: String) throws -> JSONValue { try JSONDecoder().decode(JSONValue.self, from: Data(text.utf8)) }
        let before = try json(#"{"final":"proxy","nodes":[{"name":"hk","port":1},{"name":"jp"}],"rules":[{"domain":["a.example"],"to":"proxy"},{"domain":["b.example"],"to":"direct"}]}"#)
        let after = try json(#"{"final":"direct","nodes":[{"name":"hk","port":2},{"name":"us"}],"rules":[{"domain":["b.example"],"to":"direct"},{"domain":["c.example"],"to":"proxy"}]}"#)
        let lines = ConfigChangeLine.lines(from: before, to: after)
        func texts(_ section: String, _ kind: ConfigChangeLine.Kind) -> [String] { lines.filter { $0.section == section && $0.kind == kind }.map(\.text) }
        #expect(texts("nodes", .edited) == ["hk"])
        #expect(texts("nodes", .added) == ["us"])
        #expect(texts("nodes", .removed) == ["jp"])
        #expect(texts("rules", .added).count == 1 && texts("rules", .removed).count == 1)
        #expect(texts("final", .edited).count == 1)
        #expect(ConfigChangeLine.lines(from: before, to: before).isEmpty)
        // The same rules in another order are neither new nor gone.
        let turned = try json(#"{"rules":[{"domain":["b.example"]},{"domain":["a.example"]}]}"#)
        let straight = try json(#"{"rules":[{"domain":["a.example"]},{"domain":["b.example"]}]}"#)
        #expect(ConfigChangeLine.lines(from: straight, to: turned).map(\.kind) == [.edited])
    }

    static func alert(_ changes: [AgentChange]) -> Alert {
        .agentChanges(changes.map { AgentNotice(AgentChangeText.notice($0), sinceMs: $0.sinceMs, atMs: $0.atMs, target: .openAgentChange($0.id)) })
    }

    @Test func notifiesOnceAndFollowsQuietly() async {
        let defaults = AttentionTests.freshDefaults()
        let center = FakeCenter()
        var now: UInt64 = 1000
        func notifier(inUse: Bool = false) -> Notifier {
            Notifier(center: center, defaults: defaults, allows: { _ in true }, clock: { now }, toldInApp: { inUse })
        }
        let n = notifier()
        await n.handle(Self.alert([Self.change()]))
        await n.handle(Self.alert([Self.change()]))
        #expect(center.log == ["add agent:1 active silent undo_agent"])
        #expect(center.shown["agent:1"]?.title == "Claude Code 改了 2 条规则")
        #expect(center.shown["agent:1"]?.userInfo[PostedNotification.targetKey] == "agent:1")
        now = 9000
        await n.handle(Self.alert([Self.change(at: 9000)]))
        #expect(center.log.last == "add agent:1 passive silent undo_agent")
        now = 200_000
        await n.handle(Self.alert([Self.change(at: 200_000)]))
        #expect(center.log.last == "add agent:1 active silent undo_agent")
        // A new launch does not tell it again; undone, it goes.
        await notifier().handle(Self.alert([Self.change(at: 200_000)]))
        #expect(center.log.count == 3)
        await notifier().handle(Self.alert([]))
        #expect(center.log.last == "remove agent:1")
        // Told in the app: no notification, then or later.
        await notifier(inUse: true).handle(Self.alert([Self.change(id: 2, at: 200_000)]))
        await notifier().handle(Self.alert([Self.change(id: 2, at: 200_000)]))
        #expect(center.log.count == 4)
    }

    @Test func theStoreKeepsTheListAndPutsItBack() async {
        let kernel = SampleKernel()
        kernel.respond(Methods.agentChanges.name, with: [Self.change()])
        kernel.respond(Methods.agentUndo.name, with: Version(generation: 6))
        let model = WindowModel(store: KernelStore(connection: kernel))
        let store = model.store
        store.start()
        #expect(await until { store.agentChanges.count == 1 })
        #expect(kernel.subscriptions.last?.contains(.agentChanges) == true)
        #expect(DeviceActivity(store: store, report: nil).changes.map(\.attention.id) == ["agent:1"])
        _ = model.perform(.undoAgent(1))
        #expect(await until { store.undoing == nil && kernel.calls.contains("agent.undo") })
        #expect(kernel.sent.last { $0.method == "agent.undo" }?.params == #"{"id":1}"#)
        #expect(model.agentChange == nil && store.actionError == nil)
        kernel.push(.agentChanges([]))
        #expect(await until { store.agentChanges.isEmpty })
    }

    /// Someone changed the file since: nothing is put back, and what changed is shown.
    @Test func anUndoThatWouldTakeOthersChangesAlongShowsThem() async {
        let kernel = SampleKernel()
        kernel.respond(Methods.agentChanges.name, with: [Self.change()])
        kernel.respond(Methods.agentUndo.name, with: RpcError(code: ErrorCode.fileChanged, message: "changed"))
        let model = WindowModel(store: KernelStore(connection: kernel))
        model.store.start()
        #expect(await until { model.store.agentChanges.count == 1 })
        model.page = .overview
        _ = model.perform(.undoAgent(1))
        #expect(await until { model.agentChange != nil })
        #expect(model.page == .config && model.agentChange?.id == 1)
        #expect(model.store.actionError != nil)
    }
}
