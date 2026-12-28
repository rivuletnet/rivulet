import AppKit
import RivuletControl
import SwiftUI
import Testing

@testable import RivuletKit
@testable import RivuletUI

/// The rule a step leads to is in sight in the list itself, not only the one to scroll to.
@MainActor @Suite(.serialized) struct RuleScrollTests {
    /// The page of `count` rules in a window off the screen.
    private func shown(_ sample: RuleSample, count: Int? = nil, height: CGFloat = 560, before: (RulesModel) -> Void = { _ in }) async throws -> (RulesModel, Shown) {
        let kernel = SampleKernel()
        kernel.showRules(sample, count: count)
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.runtime != nil && store.info != nil })
        let window = WindowModel(store: store)
        window.attach()
        window.page = .rules
        let rules = try #require(window.rules)
        try #require(await until { !rules.list.isEmpty && rules.hits != nil && !rules.ruleSets.isEmpty })
        before(rules)
        let page = Shown(window, rules, height: height)
        try #require(await until { page.table.map { $0.numberOfRows > 1 && !$0.visibleRect.isEmpty } == true })
        return (rules, page)
    }

    @MainActor private final class Shown {
        let model: WindowModel, rules: RulesModel, window: NSWindow

        init(_ model: WindowModel, _ rules: RulesModel, height: CGFloat) {
            (self.model, self.rules) = (model, rules)
            window = NSWindow(contentRect: CGRect(x: -9000, y: -9000, width: 830, height: height), styleMask: [.borderless], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = NSHostingView(rootView: RulesPage(model: rules))
            window.orderBack(nil)
        }

        func close() {
            window.close()
            model.detach()
        }

        var table: NSTableView? {
            func find(_ view: NSView) -> NSTableView? { (view as? NSTableView) ?? view.subviews.lazy.compactMap(find).first }
            return window.contentView.flatMap(find)
        }

        /// Whether the whole line of the rule at `i` can be seen.
        func sees(_ i: Int) -> Bool {
            window.contentView?.layoutSubtreeIfNeeded()
            guard let table, let row = rules.layout.rows.firstIndex(where: { $0.line == .rule(i) }), row < table.numberOfRows else { return false }
            return table.visibleRect.insetBy(dx: 0, dy: -1).contains(CGRect(x: table.visibleRect.midX, y: table.rect(ofRow: row).minY, width: 1, height: table.rect(ofRow: row).height))
        }

        /// What of the list shows under the line of the rule at `i`.
        func under(_ i: Int) -> CGFloat {
            guard let table, let row = rules.layout.rows.firstIndex(where: { $0.line == .rule(i) }), row < table.numberOfRows else { return -1 }
            return table.visibleRect.maxY - table.rect(ofRow: row).maxY
        }
    }

    @Test func typingStartsInTheNewRule() async throws {
        let (rules, page) = try await shown(.usual)
        defer { page.close() }
        let search = (page.window.firstResponder as? NSTextView)?.delegate
        rules.add()
        for (kind, value) in [(RuleAdding.What.site, "example.org"), (.app, "Safari")] {
            rules.choose(kind)
            try #require(await until(.seconds(2)) {
                guard let editor = page.window.firstResponder as? NSTextView,
                      let field = editor.delegate as? NSTextField else { return false }
                return field !== search && editor.string.isEmpty
            })
            let editor = try #require(page.window.firstResponder as? NSTextView)
            editor.insertText(value, replacementRange: NSRange(location: NSNotFound, length: 0))
            #expect(await until(.seconds(1)) { rules.adding?.typed == value })
            #expect(rules.search.isEmpty)
        }
    }

    @Test func theRuleLookedUp() async throws {
        let (rules, page) = try await shown(.notes, count: 300)
        defer { page.close() }
        #expect(!page.sees(200))
        rules.search = "site200.example.net"
        try #require(await until { rules.matchedIndex != nil })
        let index = try #require(rules.matchedIndex)
        #expect(index > 100)
        #expect(await until(.seconds(5)) { page.sees(index) })
    }

    @Test func theFirstOneFound() async throws {
        let (rules, page) = try await shown(.notes, count: 300)
        defer { page.close() }
        let table = try #require(page.table)
        table.scrollRowToVisible(table.numberOfRows - 1)
        #expect(await until(.seconds(5)) { page.sees(rules.list.count - 1) && !page.sees(0) })
        rules.search = "e"
        let first = try #require(rules.visible.first?.index)
        // Of the lines there are now, the first.
        #expect(await until(.seconds(5)) { table.rows(in: table.visibleRect).location == 0 }, "\(first)")
    }

    @Test func theOneOpened() async throws {
        let (rules, page) = try await shown(.notes, count: 300)
        defer { page.close() }
        rules.open(250)
        #expect(await until(.seconds(5)) { page.sees(250) })
        rules.open(4)
        #expect(await until(.seconds(5)) { page.sees(4) })
    }

    /// Its details were open, or are opened from another page, before the list shows.
    @Test func theOneOpenAsThePageComes() async throws {
        let (_, page) = try await shown(.notes, count: 300) { $0.open(250) }
        defer { page.close() }
        #expect(await until(.seconds(5)) { page.sees(250) })
    }

    /// What was looked up is still in the search as the page is come back to.
    @Test func theRuleLookedUpAsThePageComes() async throws {
        let (rules, page) = try await shown(.notes, count: 300) { $0.search = "site200.example.net" }
        defer { page.close() }
        try #require(await until { rules.matchedIndex != nil })
        page.window.contentView = nil
        page.window.contentView = NSHostingView(rootView: RulesPage(model: rules))
        #expect(await until(.seconds(5)) { rules.matchedIndex.map(page.sees) == true })
    }

    /// A line of the log names it, on another page.
    @Test func theRuleSetOpenedFromTheLog() async throws {
        let kernel = SampleKernel()
        kernel.respond(Methods.ruleSetList.name, with: (0..<60).map { RuleSetStatus(entries: 1, format: "binary", name: "set\($0)", source: "https://example.com/\($0)", type: .remote) })
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.runtime != nil && store.info != nil })
        let window = WindowModel(store: store)
        window.attach()
        window.openLog(.ruleSet("set50"))
        let rules = try #require(window.rules)
        try #require(await until { rules.ruleSets.count == 60 })
        let page = Shown(window, rules, height: 400)
        defer { page.close() }
        #expect(await until(.seconds(5)) { page.table.map { $0.rows(in: $0.visibleRect).contains(50) } == true })
        rules.ruleSetSelection = ["set3"]
        #expect(await until(.seconds(5)) { page.table.map { $0.rows(in: $0.visibleRect).contains(3) } == true })
    }

    /// The last of the list, under what was its end; or far above what is in sight.
    @Test(arguments: [nil, 2]) func theOneJustAdded(_ at: Int?) async throws {
        let (rules, page) = try await shown(.explained, count: at == nil ? nil : 300, height: 400)
        defer { page.close() }
        if at != nil {
            let table = try #require(page.table)
            table.scrollRowToVisible(table.numberOfRows - 1)
        }
        let index = at ?? rules.list.count
        rules.add(at: at)
        rules.type("shop.example.net")
        rules.editing?.draft.outbound = "proxy"
        try #require(await until { !rules.checking && rules.addable })
        #expect(!page.sees(min(index, rules.list.count - 1)))
        rules.save(.init(.write))
        try #require(await until { rules.shown?.index == index })
        #expect(await until(.seconds(5)) { page.sees(index) })
        // It stays, clear of what is said at the foot of the page.
        try await Task.sleep(for: .milliseconds(600))
        #expect(page.sees(index) && page.under(index) >= 40, "\(page.under(index)) points under it")
    }
}
