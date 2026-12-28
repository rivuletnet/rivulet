import Foundation
import RivuletControl

/// The rules as their author wrote them: which stand together, what is above and below those,
/// and what is beside one alone. The kernel says where a block begins.
public struct RuleLayout: Equatable, Sendable {
    /// What lies between two rules that do not stand together: the comment below the upper
    /// ones, the space, and the comment above the lower ones.
    public struct Seam: Hashable, Sendable {
        /// The rule under it, or the number of rules at the end.
        public let at: Int
        public var below: String?
        public var spaced = false
        public var above: String?

        public init(at: Int, below: String? = nil, spaced: Bool = false, above: String? = nil) {
            (self.at, self.below, self.spaced, self.above) = (at, below, spaced, above)
        }
    }

    public enum Line: Hashable, Sendable {
        case seam(Seam)
        case rule(Int)

        /// Where the rule stands, for a line that is one.
        public var rule: Int? { if case .rule(let i) = self { i } else { nil } }
    }

    /// A line that stays the same one while rules move, come and go.
    public struct Row: Identifiable, Hashable, Sendable {
        public let id: String
        public let line: Line

        public init(id: String, line: Line) { (self.id, self.line) = (id, line) }
    }

    struct Block: Equatable, Sendable {
        var id: Int
        var above: String?
        var below: String?
        var spaced: Bool
        /// The rules in it, by what they are and not by their place.
        var rules: [Int]
    }

    public private(set) var rows: [Row] = []
    public var lines: [Line] { rows.map(\.line) }
    /// What each rule is, whatever its place.
    private(set) var ids: [Int] = []
    private var blocks: [Block] = []
    private var comments: [Int: RuleComment] = [:]

    public init() {}

    public init(count: Int, blocks: [RuleBlock], comments: [RuleComment]) {
        self.init(ids: Array(0..<count), blocks: blocks, comments: comments, after: RuleLayout())
    }

    init(ids: [Int], blocks given: [RuleBlock], comments: [RuleComment], after old: RuleLayout) {
        self.ids = ids
        self.comments = Dictionary(comments.compactMap { c in ids[safe: Int(c.index)].map { ($0, c) } }, uniquingKeysWith: { a, _ in a })
        var starts = given.filter { ids.indices.contains(Int($0.first)) }
        if starts.first?.first != 0 { starts.insert(RuleBlock(first: 0), at: 0) }
        // A block is the one it shares most rules with.
        var free = old.blocks
        var next = (old.blocks.map(\.id).max() ?? -1) + 1
        blocks = starts.enumerated().map { n, block in
            let end = n + 1 < starts.count ? Int(starts[n + 1].first) : ids.count
            let rules = Array(ids[min(Int(block.first), end)..<end])
            var id = next
            let own = Set(rules)
            if let best = free.indices.map({ ($0, free[$0].rules.count { own.contains($0) }) }).max(by: { $0.1 < $1.1 }), best.1 > 0 {
                id = free.remove(at: best.0).id
            } else {
                next += 1
            }
            return Block(id: id, above: Self.some(block.above), below: Self.some(block.below), spaced: block.spaced == true, rules: rules)
        }
        arrange()
    }

    private static func some(_ text: String?) -> String? { text.flatMap { $0.contains { !$0.isWhitespace } ? $0 : nil } }

    private mutating func arrange() {
        rows = []
        var i = 0, below: String?
        for block in blocks {
            if below != nil || block.above != nil || block.spaced && i > 0 {
                // With a comment more or less it is another line: a list only moves the others for those.
                let has = (below == nil ? "" : " below") + (block.above == nil ? "" : " above")
                rows.append(Row(id: "seam \(block.id)\(has)", line: .seam(Seam(at: i, below: below, spaced: i > 0 && block.spaced, above: block.above))))
            }
            for rule in block.rules {
                rows.append(Row(id: Self.row(rule), line: .rule(i)))
                i += 1
            }
            below = block.below
        }
        if let below { rows.append(Row(id: "seam end", line: .seam(Seam(at: i, below: below)))) }
    }

    private static func row(_ rule: Int) -> String { "rule \(rule)" }

    /// What the line of the rule at `i` goes by.
    public func row(_ i: Int) -> String? { ids[safe: i].map(Self.row) }

    public static func == (a: RuleLayout, b: RuleLayout) -> Bool {
        a.lines == b.lines && a.ids.indices.map { a.comments[a.ids[$0]] } == b.ids.indices.map { b.comments[b.ids[$0]] }
    }

    /// A comment in one line, as the list has room for.
    public static func line(_ text: String?) -> String? {
        let lines = (text ?? "").split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        return lines.isEmpty ? nil : lines.joined(separator: " ")
    }

    /// A comment in pieces: what a pair of backticks is around is code, and loses them. Nothing
    /// else of Markdown is read.
    public static func words(_ text: String) -> [(text: String, code: Bool)] {
        var out: [(text: String, code: Bool)] = []
        func add(_ part: Substring, code: Bool = false) {
            if code || out.last?.code != false { out.append((String(part), code)) } else { out[out.count - 1].text += part }
        }
        var rest = text[...]
        while let open = rest.firstIndex(of: "`"), let close = rest[rest.index(after: open)...].firstIndex(of: "`") {
            let code = rest[rest.index(after: open)..<close]
            if code.contains(where: { !$0.isWhitespace }) {
                add(rest[..<open])
                add(code, code: true)
            } else {
                add(rest[...close])
            }
            rest = rest[rest.index(after: close)...]
        }
        add(rest)
        return out.filter { !$0.text.isEmpty }
    }

    /// All that is written of this rule alone, to be changed with it.
    public func comment(_ i: Int) -> String? { ids[safe: i].flatMap { comments[$0]?.text } }

    /// The part of it no line of the list shows yet.
    public func beside(_ i: Int) -> String? { Self.line(ids[safe: i].flatMap { comments[$0]?.beside }) }

    /// The rules that stand together with the one at `i`.
    func block(_ i: Int) -> ClosedRange<Int>? {
        var first = 0
        for block in blocks {
            let end = first + block.rules.count
            if (first..<end).contains(i) { return first...(end - 1) }
            first = end
        }
        return nil
    }

    /// Whether these can stand apart under a comment of their own: no other rule would lose
    /// what is written above or below it, and nothing is written between them.
    func parts(_ rules: ClosedRange<Int>) -> Bool {
        var first = 0
        for block in blocks {
            let own = first...(first + block.rules.count - 1)
            first += block.rules.count
            guard own.overlaps(rules) else { continue }
            let (begins, ends) = (own.lowerBound >= rules.lowerBound, own.upperBound <= rules.upperBound)
            if block.above != nil, !ends || own.lowerBound > rules.lowerBound { return false }
            if block.below != nil, !begins || own.upperBound < rules.upperBound { return false }
        }
        return true
    }

    // MARK: Moving

    /// Where a rule is put: its place among the others, and whether it joins the rules above
    /// that place or the ones under it. Between two blocks these are different places.
    public struct Place: Equatable, Sendable {
        public var at: Int
        public var under: Bool

        public init(at: Int, under: Bool) { (self.at, self.under) = (at, under) }
    }

    /// Where the rule at `from` goes when it is dropped above the line `offset` of `rows`; nil
    /// when that is where it is.
    public func place(of from: Int, droppedAt offset: Int) -> Place? {
        // List reports either edge of the lifted row for a return to its original slot.
        // Two blocks can meet without a visible separator. Neither edge changes sides.
        guard let row = rows.firstIndex(where: { $0.line == .rule(from) }),
              rows.indices.contains(offset) || offset == rows.count,
              offset != row, offset != row + 1 else { return nil }
        func rest(_ i: Int) -> Int { i > from ? i - 1 : i }
        let others = rows.enumerated().filter { $0.element.line != .rule(from) }
        let over = others.last { $0.offset < offset }?.element.line, under = others.first { $0.offset >= offset }?.element.line
        let place: Place
        if case .rule(let i)? = over { place = Place(at: rest(i) + 1, under: true) }
        else if case .rule(let i)? = under { place = Place(at: rest(i), under: false) }
        else if over == nil, from > 0 { place = Place(at: 0, under: false) }
        else if case .seam(let seam)? = over, seam.at == ids.count, from != ids.count - 1 { place = Place(at: ids.count - 1, under: true) }
        // Within its own two seams, where it is alone.
        else { return nil }
        guard place.at == from, let block = block(from) else { return place }
        return (place.under ? from > block.lowerBound : from < block.upperBound) ? nil : place
    }

    /// The list with the rule at `from` put there, as the kernel is going to say it.
    func moving(_ from: Int, to place: Place) -> RuleLayout {
        guard let rule = ids[safe: from] else { return self }
        var new = self
        new.ids.remove(at: from)
        for n in new.blocks.indices { new.blocks[n].rules.removeAll { $0 == rule } }
        new.blocks.removeAll { $0.rules.isEmpty }
        let beside = new.ids[safe: place.under ? place.at - 1 : place.at] ?? new.ids.last
        if let beside, let n = new.blocks.firstIndex(where: { $0.rules.contains(beside) }), let at = new.blocks[n].rules.firstIndex(of: beside) {
            new.blocks[n].rules.insert(rule, at: place.under ? at + 1 : at)
        }
        new.ids.insert(rule, at: min(place.at, new.ids.count))
        new.arrange()
        return new
    }

    /// Who the rules are that are there now, by who they were.
    static func identify(_ now: [RuleOrigin], after old: [RuleOrigin], ids: [Int]) -> [Int] {
        guard old.count == ids.count else { return Array(now.indices) }
        var free = Dictionary(grouping: old.indices, by: { old[$0].rule }).mapValues { $0[...] }
        var found = now.map { free[$0.rule]?.popFirst() }
        var left = Set(old.indices).subtracting(found.compactMap { $0 })
        // Changed in its place, or under the same name.
        for i in now.indices where found[i] == nil {
            let named = now[i].name.flatMap { name in left.first { old[$0].name == name } }
            if let was = named ?? (left.contains(i) ? i : nil) {
                found[i] = was
                left.remove(was)
            }
        }
        var next = (ids.max() ?? -1) + 1
        return found.map { was in
            if let was { return ids[was] }
            defer { next += 1 }
            return next
        }
    }
}
