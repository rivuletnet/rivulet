import Foundation
import RivuletControl

// A rule's details beside the list. Opening one changes nothing; what is changed there waits
// for 保存, and nothing leaves it unsaved without asking.
extension RulesModel {
    /// What goes on once the changes are saved or given up.
    public struct Leaving {
        let next: @MainActor (RulesModel) -> Void
    }

    /// How a change is saved.
    public struct Saving: Equatable, Sendable {
        public let mode: RuleEditing.Mode
        public let duration: RerouteDraft.Duration

        public init(_ mode: RuleEditing.Mode, _ duration: RerouteDraft.Duration = .hour) {
            self.mode = mode
            self.duration = duration
        }
    }

    // MARK: Reading

    public func comment(_ o: RuleOrigin) -> String? { layout.comment(o.index) }

    /// From when on it is counted, in Unix milliseconds.
    public func since(_ o: RuleOrigin) -> UInt64? { hit(o)?.sinceMs }

    /// The rule whose details show.
    public var shown: RuleOrigin? {
        guard case .edit(let i)? = editing?.kind else { return nil }
        return list[safe: i]
    }

    /// Whether a rule can be written into the configuration's file.
    public var writes: Bool { canWrite && !store.followed }

    // MARK: Opening and leaving

    /// Whether something in the details is changed and not saved.
    public var unsaved: Bool { dirty || setEditor?.changed == true || noting?.changed == true }

    /// Whether it holds what would be lost with it.
    var holds: Bool { unsaved || committing || notingBusy || undoing }

    /// Shows the details of a rule in place of what they show now.
    public func open(_ index: Int) {
        if case .edit(index)? = editing?.kind, leaving == nil { return }
        leave { $0.present(index) }
    }

    /// Shows a rule set the same way, or a new one.
    public func openSet(_ name: String?) {
        if let setEditor, setEditor.name == name, leaving == nil { return }
        leave { model in
            model.dismiss()
            model.ruleSetSelection = name.map { [$0] } ?? []
            let editor = RuleSetEditor(model: model, name: name)
            model.setEditor = editor
            Task { await editor.load() }
        }
    }

    public func close() { leave { $0.dismiss() } }

    func dismiss() {
        editing = nil
        noting = nil
        setEditor = nil
        ruleSetSelection = []
        selection = []
        opened = nil
    }

    func present(_ index: Int) {
        guard let o = list[safe: index] else { return dismiss() }
        opened = o
        var d = RuleDraft(rule: o.rule, lists: true)
        d.comment = comment(o) ?? ""
        var e = RuleEditing(kind: .edit(index), draft: d, baseline: RuleText.canonical(d.rule), mode: mode(inFile: o.fileIndex != nil))
        e.inPlace = true
        editing = e
        selection = [index]
        loadRecent()
    }

    /// Goes on with `next`, after asking when something is changed.
    public func leave(_ next: @escaping @MainActor (RulesModel) -> Void) {
        guard !undoing, !committing, !saving, !notingBusy, setEditor?.busy != true || setEditor?.ready == false else { return keepSelection() }
        guard unsaved else {
            noting = nil
            return next(self)
        }
        leaving = Leaving(next: next)
        keepSelection()
    }

    /// The list shows the rule the details are of, whatever was clicked.
    private func keepSelection() {
        if case .edit(let i)? = editing?.kind { selection = [i] } else { selection = [] }
        if let setEditor { ruleSetSelection = setEditor.name.map { [$0] } ?? [] }
    }

    public func stay() { leaving = nil }

    public func discardAndLeave() {
        guard let leaving else { return }
        self.leaving = nil
        if var e = editing, let original { e.draft = original; editing = e }
        noting = nil
        adding?.typed = ""
        setEditor?.discard()
        leaving.next(self)
    }

    /// Back to the rule as it is, which goes on showing. A new one is given up.
    public func discard() {
        leaving = nil
        guard let e = editing, let original else { return }
        if e.isNew { return dismiss() }
        if stale, case .edit(let i) = e.kind { return present(i) }
        editing?.draft = original
        commitError = nil
        restored = true
        restoring?.cancel()
        restoring = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(1_300))
            if !Task.isCancelled { self?.restored = false }
        }
    }

    // MARK: Saving

    /// Whether the change can be saved now, or once the kernel has checked it.
    public func savable(_ e: RuleEditing) -> Bool { dirty && !undoing && (!e.isNew || addable) && !saving && !committing && !store.managedBusy && problem(e) == nil }

    public func save(_ how: Saving, sure: Bool = false) {
        guard var e = editing, savable(e) else { leaving = nil; return }
        if matchesAll(e), !sure { confirmingAll = how; return }
        if let o = shown, let overlay = o.overlay { return save(e, of: o, in: overlay) }
        if e.mode != how.mode || e.duration != how.duration {
            (e.mode, e.duration) = (how.mode, how.duration)
            editing = e
        } else if previewError != nil {
            schedulePreview()
        }
        saving = true
        savingTask = Task { [weak self] in
            while let self, self.checking { try? await Task.sleep(for: .milliseconds(20)) }
            guard let self, self.editing?.id == e.id else { return }
            guard self.accepted, self.previewError == nil else {
                (self.saving, self.leaving) = (false, nil)
                return
            }
            self.commit()
            // The provider's configuration asks first, on its own.
            if !self.committing { self.saving = false }
        }
    }

    /// A temporary rule is changed where it is: in the modification that put it there.
    private func save(_ e: RuleEditing, of o: RuleOrigin, in overlay: Overlay) {
        let old = RuleText.canonical(o.rule), rule = e.draft.rule
        let ops = (overlay.ops.arrayValue ?? []).map { op -> JSONValue in
            guard case .object(var fields) = op, let value = op["value"], RuleText.canonical(value) == old else { return op }
            fields["value"] = rule
            return .object(fields)
        }
        saving = true
        savingTask = Task { [weak self] in
            while let self, self.checking { try? await Task.sleep(for: .milliseconds(20)) }
            guard let self, self.editing?.id == e.id else { return }
            defer { self.saving = false }
            guard self.previewError == nil else { self.leaving = nil; return }
            do {
                if e.draft.lasts == .always {
                    guard let base = self.generation, let made = try await self.writeKept(o, rule: rule, overlay, base: base) else { return }
                    await self.reload()
                    self.savedInPlace(e)
                    await self.tell(L("已写进配置"), undoing: base, made: made) { try? await $0.put(overlay, until: overlay.expiresAtMs) }
                } else {
                    var end = overlay.expiresAtMs
                    if case .more(let d) = e.draft.lasts { end = d.milliseconds.map { UInt64(Date().timeIntervalSince1970 * 1000) + $0 } }
                    try await self.swap(overlay, for: ops, until: end)
                    await self.reload()
                    self.savedInPlace(e)
                    self.store.said?.tell(L("已保存"), undo: { [weak self] in
                        self?.run(L("没有撤销")) { model in
                            guard let now = model.list.first(where: { RuleText.canonical($0.rule) == RuleText.canonical(rule) })?.overlay else { throw RuleConflict() }
                            try await model.swap(now, for: overlay.ops.arrayValue ?? [], until: overlay.expiresAtMs)
                        }
                    })
                }
            } catch {
                (self.commitError, self.leaving) = (KernelStore.message(error), nil)
            }
        }
    }

    /// The saved rule goes on showing, as it is now, unless something waited to go on.
    func savedInPlace(_ e: RuleEditing) {
        // It is saved: what goes on now may leave it.
        (committing, saving) = (false, false)
        guard editing?.id == e.id else { return }
        let next = leaving
        leaving = nil
        let at = switch e.kind {
        case .new(let i), .edit(let i): i
        case .move(_, let to): to
        }
        let written = RuleText.canonical(e.draft.rule)
        let found = list.indices.filter { RuleText.canonical(list[$0].rule) == written }.min { abs($0 - at) < abs($1 - at) }
        // Whatever goes on finds nothing changed.
        original = editing?.draft
        adding = nil
        if let next { return next.next(self) }
        if let index = found ?? (list.indices.contains(at) ? at : nil) { refresh(index) } else { dismiss() }
    }

    /// The details follow their rule to where it is now, without being opened again.
    private func refresh(_ index: Int) {
        guard let o = list[safe: index], var e = editing else { return }
        opened = o
        var d = RuleDraft(rule: o.rule, lists: true)
        d.comment = comment(o) ?? ""
        // The rows that say the same stay the same rows.
        for (i, row) in d.rows.enumerated() where e.draft.rows[safe: i] == row { d.rows[i].id = e.draft.rows[i].id }
        original = d
        e.kind = .edit(index)
        e.draft = d
        e.baseline = RuleText.canonical(d.rule)
        e.mode = mode(inFile: o.fileIndex != nil)
        editing = e
        (editGeneration, lookup) = (generation, nil)
        selection = [index]
        if recent == nil { loadRecent() }
    }

    /// The configuration changed: the details go with their rule. One that was changed as well
    /// is only shown anew when nothing would be lost by it.
    func settle() {
        guard let e = editing else { return }
        switch e.kind {
        case .new(let at):
            // It keeps its place in front of the same rule.
            editing?.kind = .new(at: min(at, list.count))
            editGeneration = generation
            schedulePreview()
        case .move: break
        case .edit(let i):
            guard let was = opened else { return }
            let same = list.indices.filter { list[$0].rule == was.rule }.min { abs($0 - i) < abs($1 - i) }
            if let same, dirty {
                editing?.kind = .edit(same)
                opened = list[same]
                editGeneration = generation
                selection = [same]
                schedulePreview()
            } else if !dirty {
                let named = was.name.flatMap { name in list.firstIndex { $0.name == name } }
                if let at = same ?? named { refresh(at) } else { dismiss() }
            }
        }
    }

    /// Writes the rule set that shows, then goes on to what waited for it.
    public func saveSet() {
        guard let setEditor else { return }
        Task {
            await setEditor.save()
            let next = leaving
            leaving = nil
            if !setEditor.changed { next?.next(self) }
        }
    }

    public func removeSet() {
        guard let setEditor else { return }
        Task { await setEditor.save(removing: true) }
    }

    // MARK: Taking back

    /// Says at the foot of the page what was done, with the way back to the version before.
    func tell(_ done: String, undoing base: UInt64?, made: UInt64, then: @escaping @MainActor (RulesModel) async -> Void = { _ in }) async {
        guard let said = store.said else { return }
        // It was the user's own before this. The kernel makes it follow the provider again
        // once nothing of the user's is left in it, and says so nowhere in its answer.
        await store.loadManaged()
        let text = store.isManaged ? done + " · " + TextTable.text(.message, "followed_again") : done
        guard let base else { return said.tell(text) }
        said.tell(text, undo: { [weak self] in self?.takeBack(to: base, from: made, then: then) })
    }

    private func takeBack(to generation: UInt64, from made: UInt64, then: @escaping @MainActor (RulesModel) async -> Void) {
        let connection = store.calls
        run(L("没有撤销")) { model in
            var target = generation
            if generation == 0 {
                // The first write to an unused profile gives its original file a history entry.
                let history = try await connection.call(Methods.configHistory)
                guard let index = history.firstIndex(where: { $0.generation == made }), index > 0 else { throw RuleConflict() }
                target = history[index - 1].generation
            }
            // Refused when something else changed since, which would go too.
            _ = try await connection.call(
                Methods.configRollback, Rollback(actor: KernelStore.actor, baseGeneration: made, connectionPolicy: .disconnect, generation: target))
            await then(model)
        }
    }

    // MARK: Done at once

    /// Moves a rule in the list, into the file. The list shows it there at once.
    public func move(from: Int, to place: RuleLayout.Place) {
        guard tab == .rules, let window = store.showingWindow, window.rules === self, window.inUse(),
              writes, still, noting?.changed != true,
              let o = list[safe: from], list.indices.contains(place.at),
              let c = RuleChange.move(list, file: fileRules, from: from, to: place.at, under: place.under) else { return }
        noting = nil
        let base = generation
        if store.isManaged {
            return takeOver(c, doing: L("移动规则「%@」", RuleText.title(o.rule)), failed: { $0.store.actionError = L("移动失败：%@", $1) })
        }
        arrange(from, to: place)
        Task {
            do {
                let made = try await apply(c, mode: .write, duration: .hour, note: "", base: base)
                if let made { await tell(L("已移到第 %@ 条", place.at + 1), undoing: base, made: made) }
            } catch {
                store.actionError = L("移动失败：%@", KernelStore.message(error))
            }
            await arranged()
        }
    }

    /// Takes a temporary rule back, and can put it there again for as long as it had left.
    public func end(_ o: RuleOrigin) {
        guard !undoing, let overlay = o.overlay else { return }
        Task {
            do {
                _ = try await store.calls.call(Methods.overlayRemove, RemoveOverlay(actor: KernelStore.actor, id: overlay.id))
                store.said?.tell(L("已撤销临时规则"), undo: { [weak self] in
                    self?.run(L("没有找回"), done: L("已找回")) { try await $0.put(overlay, until: overlay.expiresAtMs) }
                }, undoing: L("找回"))
            } catch {
                store.actionError = L("撤销失败：%@", KernelStore.message(error))
            }
        }
    }

    /// Whether what a temporary rule does can go into the file as it is.
    public func canKeep(_ o: RuleOrigin) -> Bool { writes && o.overlay?.ops.arrayValue?.count == 1 }

    /// Writes a temporary rule into the file at the place it has among the rules in effect.
    /// Nil when that asks first, of a provider's configuration.
    private func writeKept(_ o: RuleOrigin, rule: JSONValue, _ overlay: Overlay, base: UInt64) async throws -> UInt64? {
        guard canKeep(o), let op = overlay.ops.arrayValue?.first else { throw RuleConflict() }
        let rest = list.enumerated().filter { $0.offset != o.index }.map(\.element)
        let ops: [JSONValue]
        if op["op"]?.stringValue == "replace_rule", case .string? = op["rule"], case .object(var fields) = op {
            fields["value"] = rule
            ops = [.object(fields)]
        } else if op["op"]?.stringValue == "insert_rule" {
            ops = RuleChange.insert(rest, file: fileRules, at: o.index, value: rule).write ?? []
        } else {
            throw RuleConflict()
        }
        if store.isManaged {
            takeOver(RuleChange(overlay: [], write: ops), doing: L("写进规则「%@」", RuleText.title(rule)), replacing: [overlay.id],
                     failed: { ($0.commitError, $0.leaving) = ($1, nil) })
            return nil
        }
        return try await store.calls.call(
            Methods.configWrite, WritePatch(actor: KernelStore.actor, baseGeneration: base, basePath: path, connectionPolicy: .disconnect,
                patch: RuleChange.json(ops), replacesOverlays: [overlay.id])).generation
    }

    private func run(_ failure: String, done: String = TextTable.text(.reason, "change.undone"), _ body: @escaping @MainActor (RulesModel) async throws -> Void) {
        guard !undoing else { return }
        undoing = true
        Task {
            defer { undoing = false }
            do {
                try await body(self)
                await reload()
                store.said?.tell(done)
            } catch {
                let other = (error as? RpcError)?.code == ErrorCode.generationConflict
                store.actionError = other ? L("%@：之后又有别的改动", failure) : L("%@：%@", failure, KernelStore.message(error))
            }
        }
    }

    private func put(_ overlay: Overlay, for ops: [JSONValue]? = nil, until end: UInt64?) async throws {
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        if let end, end <= now { throw RuleConflict() }
        _ = try await store.calls.call(
            Methods.overlayAdd,
            NewOverlay(actor: KernelStore.actor, connectionPolicy: .disconnect, expiresInMs: end.map { $0 - now }, note: overlay.note,
                       patch: RuleChange.json(ops ?? overlay.ops.arrayValue ?? [])))
    }

    /// Another modification in the place of one. The rule must not be there twice, so the old
    /// one goes first; it returns when the new one cannot be.
    private func swap(_ overlay: Overlay, for ops: [JSONValue], until end: UInt64?) async throws {
        _ = try await store.calls.call(Methods.overlayRemove, RemoveOverlay(actor: KernelStore.actor, id: overlay.id))
        do { try await put(overlay, for: ops, until: end) } catch {
            try? await put(overlay, until: overlay.expiresAtMs)
            throw error
        }
    }

    // MARK: Connections

    /// The latest connections by the rule that shows.
    func loadRecent() {
        recentTask?.cancel()
        guard store.runs, store.status.isOpen, let o = shown, let generation else {
            recent = []
            return
        }
        recent = nil
        let connection = store.connection
        recentTask = Task { [weak self] in
            // Many clicked through in a row ask once.
            try? await Task.sleep(for: .milliseconds(120))
            guard !Task.isCancelled else { return }
            let rows = await RuleFlows.read(connection)
            guard let self, !Task.isCancelled else { return }
            // RuleFlows is newest first. Count distinct hosts only after matching the rule.
            var hosts = Set<String>()
            var recent: [FlowRow] = []
            for row in rows where RuleFlows.took(row, o, generation: generation) {
                if hosts.insert(row.host.lowercased()).inserted { recent.append(row) }
                if recent.count == 5 { break }
            }
            self.recent = recent
        }
    }
}

/// The latest connections, for the rule each took.
enum RuleFlows {
    @MainActor static func read(_ connection: any KernelConnection) async -> [FlowRow] {
        func page(_ scope: FlowScope) async -> [FlowRow] {
            ((try? await connection.call(Methods.flowsList, FlowPage(limit: 500, scope: scope)))?.flows ?? []).map(FlowRow.init(flow:))
        }
        async let active = page(.active)
        async let closed = page(.closed)
        async let refused = page(.rejected)
        let (a, c, r) = await (active, closed, refused)
        return (a + c + r).sorted { ($0.endedMs ?? $0.startedMs) > ($1.endedMs ?? $1.startedMs) }
    }

    /// By its name, which holds over changes of the configuration, or by its number in this one.
    static func took(_ row: FlowRow, _ o: RuleOrigin, generation: UInt64) -> Bool {
        if let name = o.name { return row.reason.contains("(\(name))") }
        return row.generation == generation && unnamedRule(row.reason) == o.index + 1
    }
}

extension RuleEditing {
    public var isNew: Bool { if case .new = kind { true } else { false } }
}
