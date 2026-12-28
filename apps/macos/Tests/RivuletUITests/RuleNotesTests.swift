import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// What is written around rules: where a dragged one lands, that lines stay the same lines, and
/// that a comment is changed only when it is saved.
@MainActor @Suite struct RuleNotesTests {
    /// Rules 0 and 1 under a title, 2 and 3 after a space, 4 with a line below it.
    private let layout = RuleLayout(
        count: 5, blocks: [RuleBlock(above: "一", first: 0), RuleBlock(first: 2, spaced: true), RuleBlock(above: "三", below: "完", first: 4, spaced: true)], comments: [])

    private func page(_ sample: RuleSample = .notes) async throws -> (SampleKernel, WindowModel, RulesModel) {
        let kernel = SampleKernel()
        kernel.showRules(sample)
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.runtime != nil && store.info != nil })
        let window = WindowModel(store: store)
        // A busy computer may look late.
        window.said.lasts = (.seconds(120), .seconds(120))
        window.attach()
        window.page = .rules
        let rules = try #require(window.rules)
        try #require(await until { !rules.list.isEmpty && rules.list.allSatisfy { rules.hit($0) != nil } })
        return (kernel, window, rules)
    }

    private func written(_ kernel: SampleKernel) -> [String] {
        kernel.sent.filter { [Methods.configWrite.name, Methods.configRollback.name].contains($0.method) }.map(\.method)
    }

    /// Only what a pair of backticks is around is code; every other mark stays as it was written.
    @Test(arguments: [
        ("`rivulet mode direct`：全部直连", ["<rivulet mode direct>", "：全部直连"]),
        ("先 `a` 再 `b`", ["先 ", "<a>", " 再 ", "<b>"]),
        ("只有一个 ` 的", ["只有一个 ` 的"]), ("`a` 和 `", ["<a>", " 和 `"]),
        ("**粗** [链接](x) ``", ["**粗** [链接](x) ``"]), ("```sh", ["```sh"]), ("", []),
    ])
    func whatBackticksAreAroundIsCode(text: String, parts: [String]) {
        #expect(RuleLayout.words(text).map { $0.code ? "<\($0.text)>" : $0.text } == parts)
    }

    @Test func aDropBetweenTwoBlocksJoinsTheOneItIsNextTo() {
        // title 0 1 space 2 3 space+title 4 below
        #expect(layout.lines.count == 9)
        #expect(layout.place(of: 0, droppedAt: 3) == .init(at: 1, under: true), "the last of its own block")
        #expect(layout.place(of: 0, droppedAt: 4) == .init(at: 1, under: false), "the first of the next")
        #expect(layout.place(of: 4, droppedAt: 3) == .init(at: 2, under: true))
        #expect(layout.place(of: 4, droppedAt: 4) == .init(at: 2, under: false))
        #expect(layout.place(of: 2, droppedAt: 0) == .init(at: 0, under: false), "over the first title is under it")
        #expect(layout.place(of: 2, droppedAt: 1) == .init(at: 0, under: false))
        #expect(layout.place(of: 0, droppedAt: 9) == .init(at: 4, under: true))
    }

    @Test func aDropWhereItIsIsNone() {
        #expect(layout.place(of: 1, droppedAt: 2) == nil && layout.place(of: 1, droppedAt: 3) == nil)
        #expect(layout.place(of: 1, droppedAt: 4) == .init(at: 1, under: false), "over the space it changes sides")
        #expect(layout.place(of: 2, droppedAt: 3) == .init(at: 2, under: true))
        #expect(layout.place(of: 2, droppedAt: 4) == nil && layout.place(of: 2, droppedAt: 5) == nil)
        let bare = RuleLayout(count: 3, blocks: [], comments: [])
        #expect(bare.place(of: 1, droppedAt: 1) == nil && bare.place(of: 1, droppedAt: 2) == nil)
        #expect(bare.place(of: 0, droppedAt: 3) == .init(at: 2, under: true) && bare.place(of: 2, droppedAt: 0) == .init(at: 0, under: false))
    }

    @Test(arguments: [true, false])
    func leavingRulesCancelsALateDrop(switchPage: Bool) async throws {
        let (kernel, window, rules) = try await page()
        defer { window.detach() }
        let original = rules.list
        if switchPage { window.page = .overview } else { window.inUse = { false } }
        rules.move(from: 0, to: .init(at: 2, under: true))
        try #require(await until { rules.still })
        #expect(rules.list == original)
        #expect(written(kernel).isEmpty)
    }

    @Test func returningToTheLiftedRowKeepsItsBlock() {
        // A block boundary need not have visible text or spacing.
        for list in [layout, RuleLayout(count: 3, blocks: [.init(first: 0), .init(first: 1)], comments: [])] {
            for (offset, row) in list.rows.enumerated() {
                guard let i = row.line.rule else { continue }
                #expect(list.place(of: i, droppedAt: offset) == nil)
                #expect(list.place(of: i, droppedAt: offset + 1) == nil)
            }
        }
    }

    /// Any other rule keeps what is above and below it.
    @Test func onlySomeCanStandApart() {
        func can(_ range: ClosedRange<Int>) -> Bool { layout.parts(range) }
        #expect(can(0...1) && can(1...1) && !can(0...0), "the title would go with the first ones only")
        #expect(can(2...2) && can(3...3) && can(2...3) && can(0...3) && can(1...2))
        #expect(can(4...4) && !can(3...4), "a title is between them")
        let long = RuleLayout(count: 4, blocks: [RuleBlock(below: "完", first: 0)], comments: [])
        #expect(long.parts(0...1) && long.parts(0...3) && !long.parts(2...3) && !long.parts(1...2))
    }

    @Test func aCommentHalfWrittenIsAskedAboutBeforeAnotherPage() async throws {
        let (_, window, rules) = try await page()
        defer { window.detach() }
        rules.note(.above, at: 2)
        #expect(!rules.unsaved && !rules.holds, "only opened")
        rules.noting?.text = "广告和统计"
        #expect(rules.unsaved && rules.holds)
        window.page = .logs
        #expect(window.page == .rules && rules.leaving != nil)
        rules.stay()
        #expect(rules.noting?.text == "广告和统计" && window.page == .rules)
        window.page = .logs
        rules.discardAndLeave()
        #expect(window.page == .logs && !rules.unsaved)
    }

    @Test func movedTheOtherLinesStayTheSame() async throws {
        let (_, window, rules) = try await page()
        defer { window.detach() }
        let before = rules.layout.rows.map(\.id), hits = rules.list.map { rules.hit($0)?.hits }
        // The first under 广告 becomes the last of the block above it.
        rules.move(from: 2, to: .init(at: 2, under: true))
        #expect(rules.layout.lines[3] == .rule(2) && rules.layout.lines[4] == .seam(.init(at: 3, spaced: true, above: "广告")), "at once")
        #expect(Set(rules.layout.rows.map(\.id)) == Set(before))
        let shown = rules.layout.rows
        #expect(await until { window.said.word?.undoable == true && rules.still })
        #expect(rules.layout.rows == shown, "as the kernel says it")
        #expect(rules.list.map { rules.hit($0)?.hits } == hits, "the counts stay with their rules")
        window.said.takeBack()
        #expect(await until { rules.layout.rows.map(\.id) == before })
    }

    @Test func aTitleIsChangedOnlyWhenSaved() async throws {
        let (kernel, window, rules) = try await page()
        defer { window.detach() }
        rules.note(.above, at: 2)
        #expect(rules.noting?.text == "广告" && rules.noting?.changed == false)
        rules.leaveNote()
        #expect(rules.noting == nil && rules.leaving == nil, "looked at only")
        rules.note(.above, at: 2)
        rules.noting?.text = "广告和统计"
        rules.leaveNote()
        #expect(rules.noting != nil && rules.leaving != nil && written(kernel).isEmpty)
        rules.stay()
        #expect(rules.noting?.text == "广告和统计")
        rules.discardNote()
        #expect(rules.noting == nil && rules.seam(2)?.above == "广告" && written(kernel).isEmpty)
        rules.note(.above, at: 2)
        rules.noting?.text = "广告和统计"
        rules.saveNote()
        #expect(await until { rules.noting == nil && rules.seam(2)?.above == "广告和统计" })
        #expect(await until { window.said.word?.undoable == true })
        window.said.takeBack()
        #expect(await until { rules.seam(2)?.above == "广告" })
        #expect(written(kernel) == [Methods.configWrite.name, Methods.configRollback.name])
    }

    @Test func emptiedItIsGoneAndTheSpaceStays() async throws {
        let (_, window, rules) = try await page()
        defer { window.detach() }
        rules.note(.above, at: 2)
        rules.noting?.text = " \n"
        rules.saveNote()
        #expect(await until { rules.noting == nil && rules.seam(2) == .init(at: 2, spaced: true) })
        #expect(await until { window.said.word?.text == "已去掉注释" })
        rules.note(.above, at: 2)
        rules.noting?.text = "又有了"
        rules.saveNote()
        #expect(await until { rules.seam(2)?.above == "又有了" && window.said.word?.text == "已加注释" })
        rules.note(.below, at: 8)
        rules.noting?.text = "每周看一次"
        rules.saveNote()
        #expect(await until { rules.seam(8)?.below == "每周看一次" })
    }

    @Test func rulesNextToEachOtherGetOneTogether() async throws {
        let (kernel, window, rules) = try await page(.bare)
        defer { window.detach() }
        let bare = rules.layout.lines
        #expect(!rules.notable(over: [rules.list[1], rules.list[3]]), "not next to each other")
        let few = Array(rules.list[2...4])
        #expect(rules.notable(over: few))
        rules.note(over: few)
        #expect(rules.noting?.parts == true && rules.noting?.at == 2 && rules.layout.lines == bare)
        rules.noting?.text = "国内"
        rules.saveNote()
        #expect(await until { rules.layout.lines.count == bare.count + 2 })
        #expect(rules.layout.lines[2] == .seam(.init(at: 2, spaced: true, above: "国内")) && rules.layout.lines[6] == .seam(.init(at: 5, spaced: true)))
        let sent = try #require(kernel.sent.last { $0.method == Methods.configWrite.name }?.params)
        let patch = try #require(try JSONDecoder().decode(WritePatch.self, from: Data(sent.utf8)).patch)
        #expect(patch.contains(#""first":2"#) && patch.contains(#""last":4"#) && patch.contains(#""above":"国内""#))
        #expect(await until { window.said.word?.undoable == true })
        window.said.takeBack()
        #expect(await until { rules.layout.lines == bare })
    }

    @Test func onceMoreItIsTheOneThatIsThere() async throws {
        let (_, window, rules) = try await page()
        defer { window.detach() }
        rules.note(over: [rules.list[2]])
        #expect(rules.noting?.text == "广告" && rules.noting?.parts == false)
    }

    @Test func aRefusedOneKeepsWhatWasWritten() async throws {
        let (kernel, window, rules) = try await page()
        defer { window.detach() }
        rules.note(.above, at: 2)
        rules.noting?.text = "广告和统计"
        // Someone else changes the configuration first.
        let generation = try await kernel.call(Methods.configGet).generation
        _ = try await kernel.call(Methods.configWrite, WritePatch(actor: "agent", baseGeneration: generation, patch: #"[{"op":"remove_rule","section":"rules","rule":0}]"#))
        #expect(await until { rules.list.count == 8 && rules.noting?.at == 1 }, "it goes with its rules")
        #expect(rules.noting?.text == "广告和统计")
        rules.saveNote()
        #expect(await until { rules.seam(1)?.above == "广告和统计" && rules.noting == nil })
    }

    @Test func whatIsNotInTheFileHasNone() async throws {
        let (_, window, rules) = try await page(.temporary)
        defer { window.detach() }
        let temporary = try #require(rules.list.first { $0.overlay != nil })
        #expect(!rules.notable(over: [temporary]) && !rules.notable(temporary.index))
    }

    @Test func theReasonsAboutCommentsStandAlone() {
        let data = try? JSONDecoder().decode(JSONValue.self, from: Data(#"{"diagnostics":[{"code":"rules.commented_out","message":"m","column":1,"line":1,"path":"/0/above"}]}"#.utf8))
        let error = RpcError(code: ErrorCode.invalidConfig, data: data, message: "invalid", reasonCode: .rpcInvalidConfig)
        #expect(RulesModel.refusal(error).hasPrefix("写出来像被注释掉的规则"))
    }
}
