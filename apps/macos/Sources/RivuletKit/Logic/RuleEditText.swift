import RivuletControl

// What the rule editor says about an edit, on a window and on a phone.
@MainActor
extension RulesModel {
    package func title(_ edit: RuleEditing) -> String {
        switch edit.kind {
        case .new: lookup == nil ? "添加规则" : "更改走向"
        case .edit: "编辑规则"
        case .move: "移动规则"
        }
    }

    package func position(_ edit: RuleEditing) -> String {
        switch edit.kind {
        case .new(let i): i == list.count ? "末尾" : "第 \(i + 1) 位"
        case .edit(let i): "第 \(i + 1) 位"
        case .move(let from, let to): "第 \(from + 1) 位 → 第 \(to + 1) 位"
        }
    }

    package func issue(_ edit: RuleEditing) -> String? { commitError ?? problem(edit) ?? previewError }

    func takesOver(_ edit: RuleEditing) -> Bool { store.isManaged && edit.mode == .write }

    /// A file to write into, and the rule in it.
    package func offersWrite(_ edit: RuleEditing) -> Bool {
        guard canWrite else { return false }
        if case .edit(let i) = edit.kind { return list[safe: i]?.fileIndex != nil }
        return true
    }

    package func ready(_ edit: RuleEditing) -> Bool {
        !committing && !store.managedBusy && !checking && accepted && problem(edit) == nil
    }

    package func commitTitle(_ edit: RuleEditing) -> String {
        committing ? "应用中…" : takesOver(edit) ? "保存…" : edit.mode == .write ? "保存" : "临时应用"
    }

    /// Without conditions a rule takes everything that reaches it.
    package func matchesAll(_ edit: RuleEditing) -> Bool {
        if case .move = edit.kind { return false }
        return edit.draft.rows.isEmpty && edit.draft.extra.isEmpty
    }

    /// Where the looked-up destination, or the rule as saved, goes now.
    package func currentTarget(_ edit: RuleEditing) -> String? {
        if lookup != nil {
            switch explanation?.verdict {
            case .route(let outbound, _): return store.outboundName(outbound)
            case .reject(let drop): return drop ? "丢弃" : "拦截"
            default: return nil
            }
        }
        if case .edit(let i) = edit.kind, let row = list[safe: i] {
            return RuleText.isReject(row.rule) ? RuleText.target(row.rule) : store.outboundName(RuleText.target(row.rule))
        }
        return nil
    }
}
