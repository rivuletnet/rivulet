import Foundation
import RivuletControl

/// A comment above or below rules that stand together, written where it shows.
public struct RuleNoting: Equatable, Sendable {
    public enum Side: Equatable, Sendable { case above, below }

    public let side: Side
    /// The seam it is in: the rule under it, or the number of rules at the end.
    public internal(set) var at: Int
    /// The rules it is about, by what they are.
    let rules: [Int]
    /// These stand together only once it is saved.
    public let parts: Bool
    public let was: String
    public var text: String
    public internal(set) var error: String?

    public var written: String { text.trimmingCharacters(in: .whitespacesAndNewlines) }
    public var changed: Bool { written != was.trimmingCharacters(in: .whitespacesAndNewlines) }
}

extension RulesModel {
    /// Whether what is written around the rule at `i` can be changed: the file has it.
    public func notable(_ i: Int) -> Bool { writes && list[safe: i]?.fileIndex != nil }

    /// Whether the comment on this side of a seam can be changed, or one be written there.
    public func notable(_ side: RuleNoting.Side, at: Int) -> Bool {
        guard writes, let block = layout.block(side == .above ? at : at - 1) else { return false }
        return list[block].contains { $0.fileIndex != nil }
    }

    /// The comment above the rules that begin at `i`, or below those that end before it.
    public func note(_ side: RuleNoting.Side, at i: Int) {
        guard notable(side, at: i), let block = layout.block(side == .above ? i : i - 1) else { return }
        let was = seam(i).flatMap { side == .above ? $0.above : $0.below } ?? ""
        begin(RuleNoting(side: side, at: i, rules: Array(layout.ids[block]), parts: false, was: was, text: was))
    }

    /// Whether these are rules of the file, next to each other.
    public func together(_ rules: [RuleOrigin]) -> Bool { writes && together(rules) != nil }

    private func together(_ rules: [RuleOrigin]) -> ClosedRange<Int>? {
        guard let first = rules.map(\.index).min(), let last = rules.map(\.index).max(), last - first == rules.count - 1, list.indices.contains(last) else { return nil }
        let places = list[first...last].compactMap(\.fileIndex)
        return places.count == rules.count && places.last! - places.first! == rules.count - 1 ? first...last : nil
    }

    /// Whether what is above these rules is theirs: all that stand together, or the first of
    /// them asked about alone.
    public func titled(_ rules: [RuleOrigin]) -> Bool {
        guard let range = together(rules), seam(range.lowerBound)?.above != nil else { return false }
        return range.count == 1 || layout.block(range.lowerBound) == range
    }

    /// Whether a comment can be written above these alone, or the one there changed.
    public func notable(over rules: [RuleOrigin]) -> Bool {
        guard writes, let range = together(rules) else { return false }
        return titled(rules) || layout.parts(range)
    }

    /// One comment for these rules, which stand together from then on. Above what has one
    /// already, that one is changed.
    public func note(over rules: [RuleOrigin]) {
        guard notable(over: rules), let range = together(rules) else { return }
        if titled(rules) || layout.block(range.lowerBound) == range { return note(.above, at: range.lowerBound) }
        begin(RuleNoting(side: .above, at: range.lowerBound, rules: Array(layout.ids[range]), parts: true, was: "", text: ""))
        guard noting?.parts == true, let first = list[range.lowerBound].fileIndex, let last = list[range.upperBound].fileIndex else { return }
        // The file may have more between them than the list shows: said before it is written.
        let patch = RuleChange.json(RuleChange.note(L("注释"), .above, of: first...last, parts: true)), connection = store.calls, ids = noting?.rules
        Task {
            do { _ = try await connection.call(Methods.configPlan, PlanRequest(variant: .patch(patch), target: store.isManaged ? .takeover : .write)) } catch {
                if noting?.rules == ids, !notingBusy, let reason = Self.commentReason(error) { noting?.error = reason }
            }
        }
    }

    public func seam(_ i: Int) -> RuleLayout.Seam? {
        for case .seam(let seam) in layout.lines where seam.at == i { return seam }
        return nil
    }

    private func begin(_ new: RuleNoting) {
        if let noting, noting.at == new.at, noting.side == new.side { return }
        leave { $0.noting = new }
    }

    public func discardNote() { (noting, leaving) = (nil, nil) }

    /// It is left without a word when nothing was changed in it, and asks otherwise.
    public func leaveNote() {
        guard let noting, !notingBusy, leaving == nil else { return }
        if noting.changed { leaving = Leaving { _ in } } else { self.noting = nil }
    }

    public func saveNote() {
        guard let note = noting, !notingBusy else { return }
        let next = leaving
        guard note.changed else {
            discardNote()
            next?.next(self)
            return
        }
        let places = note.rules.compactMap { id in layout.ids.firstIndex(of: id).flatMap { list[$0].fileIndex } }
        guard let first = places.min(), let last = places.max(), let base = generation else { return refuse(KernelStore.message(RuleConflict())) }
        let ops = RuleChange.note(note.written, note.side, of: first...last, parts: note.parts)
        let done: @MainActor (RulesModel, UInt64?) async -> Void = { model, made in
            await model.loadConfig()
            (model.noting, model.notingBusy, model.leaving) = (nil, false, nil)
            if let made { await model.tell(note.was.isEmpty ? L("已加注释") : note.written.isEmpty ? L("已去掉注释") : L("已保存"), undoing: base, made: made) }
            next?.next(model)
            await model.reload()
        }
        noting?.error = nil
        if store.isManaged {
            return takeOver(RuleChange(overlay: [], write: ops), doing: L("改规则的注释"), failed: { $0.refuse($1) }, then: { await done($0, nil) })
        }
        notingBusy = true
        Task {
            do { await done(self, try await apply(RuleChange(overlay: [], write: ops), mode: .write, duration: .hour, note: "", base: base)) }
            catch { refuse(Self.refusal(error)) }
        }
    }

    private func refuse(_ reason: String) {
        (notingBusy, leaving) = (false, nil)
        noting?.error = reason
    }

    /// The configuration changed: the comment goes with its rules, or with them when they are gone.
    func settleNote() {
        guard let noting else { return }
        let now = noting.rules.compactMap { layout.ids.firstIndex(of: $0) }
        guard let first = now.min(), let last = now.max() else {
            if !notingBusy { self.noting = nil }
            return
        }
        self.noting?.at = noting.side == .above ? first : last + 1
    }
}
