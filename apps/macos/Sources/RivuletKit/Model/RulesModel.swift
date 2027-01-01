import Foundation
import Observation
import RivuletControl

/// A draft survives page switches. The window polls counts only while rules are visible.
@MainActor @Observable
public final class RulesModel {
    public enum Tab: String, CaseIterable, Sendable {
        case rules, ruleSets

        public var label: String {
            switch self {
            case .rules: TextTable.text(.word, "mode.rule")
            case .ruleSets: TextTable.text(.objectKind, "rule_set")
            }
        }
    }

    public var tab: Tab = .rules {
        didSet { if tab != oldValue { dismiss() } }
    }
    /// Filters the list; a domain or address also asks the kernel where it would go.
    public var search = "" {
        didSet { if search != oldValue { searchChanged() } }
    }
    /// The editor opens on an explicit action, never during selection.
    public var selection: Set<Int> = []
    public var ruleSetSelection: Set<String> = []

    public private(set) var list: [RuleOrigin] = []
    /// `route.final`.
    public private(set) var final: String?
    public private(set) var hits: RouteHits?
    /// What is known of each rule goes with it when rules move, until the kernel says it anew:
    /// by what the rule is, see ``RuleLayout``.
    private var counts: [Int: RuleHit] = [:]
    @ObservationIgnored private var found: [Int: RuleFinding] = [:]
    public private(set) var topHits: UInt64 = 0
    @ObservationIgnored private var counted: UInt64?
    /// The rules as the file lays them out, by the position in effect.
    public private(set) var layout = RuleLayout()
    /// A rule was moved here and the kernel has not said so yet: this is what it had before.
    private var moving: UInt64?
    /// Another can be moved once the last one is.
    public var still: Bool { moving == nil && !undoing }
    /// Until the restored configuration is read, the visible rows belong to the old version.
    public internal(set) var undoing = false
    /// Rules the kernel says can never match, by effective position.
    public private(set) var shadowed: [Int: RuleFinding] = [:]
    public private(set) var ruleSets: [RuleSetStatus] = []
    /// Whether they were read once.
    public private(set) var setsLoaded = false
    public private(set) var updating: Set<String> = []
    /// What kind of error each rule set last failed with, from `rule_set_failed` while the
    /// page is shown (the list only has the message).
    public private(set) var failureKinds: [String: RuleSetErrorKind] = [:]

    func ruleSetFailed(tag: String, kind: RuleSetErrorKind) {
        failureKinds[tag] = kind
    }
    /// When the counts and countdowns were last read; cells read it so they follow.
    public private(set) var now = Date()

    /// The search as a destination, what the kernel says about it and which rule sets have it.
    public private(set) var destination: String?
    public private(set) var explanation: Explanation?
    public private(set) var inSets: RuleSetMatch?
    public private(set) var queryError: String?

    /// The file's rules, for writing; whether the daemon was started from a file at all.
    @ObservationIgnored private(set) var fileRules: [JSONValue] = []
    public private(set) var fromFile = false
    private(set) var generation: UInt64?
    /// Whether the kernel has said what the rules are: none is not the same as not known.
    public var loaded: Bool { generation != nil }
    private(set) var path: String?
    @ObservationIgnored private var read = 0
    @ObservationIgnored private var appliedRead = 0
    var editGeneration: UInt64?
    private var editPath: String?
    public internal(set) var original: RuleDraft?
    /// The rule as it was when its details opened.
    @ObservationIgnored var opened: RuleOrigin?
    public internal(set) var lookup: String?
    public private(set) var checking = false
    public var stale: Bool { editing != nil && (editGeneration != generation || editPath != path) }
    public var dirty: Bool {
        guard let editing else { return false }
        if case .move = editing.kind { return true }
        return editing.draft != original || adding?.typed.isEmpty == false
    }

    /// The rule being added, edited or moved.
    public var editing: RuleEditing? {
        didSet {
            if editing?.draft != oldValue?.draft { restored = false }
            if editing?.id != oldValue?.id {
                restored = false
                if editing?.isNew != true { adding = nil }
                original = editing?.draft
                editGeneration = generation
                editPath = path
                lookup = nil
                commitError = nil
                schedulePreview()
            } else if editing?.draft != oldValue?.draft || editing?.mode != oldValue?.mode {
                commitError = nil
                schedulePreview()
            }
        }
    }
    public private(set) var preview: RoutePreview?
    /// The kernel accepts the change as it is now.
    public private(set) var accepted = false
    public private(set) var previewError: String?
    public internal(set) var committing = false
    public internal(set) var commitError: String?

    /// The rule set whose details show, instead of a rule's.
    public internal(set) var setEditor: RuleSetEditor?
    /// A comment above or below rules, while it is written.
    public var noting: RuleNoting?
    public internal(set) var notingBusy = false
    /// What waits for the changes in the details to be saved or given up.
    public internal(set) var leaving: Leaving?
    /// Saving waits for the kernel to check the change, then for it to take effect.
    public internal(set) var saving = false
    /// The rule matches everything that reaches it: saving waits for a yes.
    public var confirmingAll: Saving?
    /// The rule being added beside the list, while it is put together.
    public internal(set) var adding: RuleAdding?
    @ObservationIgnored var placing: Task<Void, Never>?
    /// The changes were given up a moment ago.
    public internal(set) var restored = false
    /// The latest connections that went by the rule whose details show.
    public internal(set) var recent: [FlowRow]?
    @ObservationIgnored var recentTask: Task<Void, Never>?
    @ObservationIgnored var restoring: Task<Void, Never>?
    @ObservationIgnored var savingTask: Task<Void, Never>?

    @ObservationIgnored public let store: KernelStore
    @ObservationIgnored private var queryTask: Task<Void, Never>?
    @ObservationIgnored private var previewTask: Task<Void, Never>?

    public init(store: KernelStore) {
        self.store = store
    }

    func attach() {
        Task {
            await load()
            if editing != nil { schedulePreview() }
            if destination != nil { searchChanged() }
        }
    }

    func detach() {
        queryTask?.cancel()
        previewTask?.cancel()
        recentTask?.cancel()
        if noting?.changed != true { noting = nil }
    }

    func load() async {
        async let s: Void = loadRuleSets()
        // Counts and findings are by position: the rules they are of come first.
        await loadConfig()
        async let h: Void = loadHits()
        async let f: Void = loadFindings()
        _ = await (h, f, s)
    }

    func loadConfig() async {
        read += 1
        let ticket = read
        // A write and its change event both reload. A newer request in flight
        // must not let the write return while the editor still sees the old base.
        // Nothing else reads a configuration that does not run for its store.
        if !store.runs { await store.loadConfig() }
        guard let v = try? await store.calls.call(Methods.configGet), ticket > appliedRead, v.generation != moving else { return }
        appliedRead = ticket
        let base = ChangeBase(v)
        let (oldList, oldRules, oldGeneration) = (list, fileRules, generation)
        let ids = layout.ids
        list = RuleOrigin.list(effective: v.config, file: base.config, overlays: v.overlays, blocks: v.ruleBlocks ?? [])
        fileRules = Profile.rules(base.config)
        fromFile = v.file.fromFile && base.rulesKnown
        generation = v.generation
        path = v.file.path
        // Something else changed, a subscription's nodes say: the rule is edited on.
        if editing != nil, editPath == path, editGeneration == oldGeneration, list == oldList, fileRules == oldRules { editGeneration = generation }
        if editing != nil, generation != oldGeneration || stale { schedulePreview() }
        // Nothing is changed for a while where nothing runs.
        if !store.runs, editing?.mode == .temporary { editing?.mode = .write }
        let now = RuleLayout(ids: RuleLayout.identify(list, after: oldList, ids: ids), blocks: v.ruleBlocks ?? [], comments: v.ruleComments ?? [], after: layout)
        if now != layout || now.rows != layout.rows { layout = now }
        place()
        if editing?.inPlace == true, !saving, !committing { settle() }
        settleNote()
        if let setEditor, setEditor.changed == false, !setEditor.busy { Task { await setEditor.load(again: true) } }
        final = Profile.final(v.config)
        if !store.runs { (ruleSets, setsLoaded) = (Self.declared(v.config), true) }
        selection.formIntersection(Set(list.map(\.index)))
    }

    /// The rule sets a configuration that is not in use names: none is loaded for it.
    private static func declared(_ config: JSONValue) -> [RuleSetStatus] {
        (config["rule_sets"]?.arrayValue ?? []).compactMap { set in
            guard let name = Profile.name(set) else { return nil }
            return RuleSetStatus(
                entries: 0, format: set["format"]?.stringValue ?? "", name: name,
                source: (set["url"] ?? set["path"])?.stringValue ?? "", type: RuleSetType(rawValue: set["type"]?.stringValue ?? "remote"))
        }
    }

    func loadHits() async {
        guard store.runs else { return }
        // Older kernels have no counts; the columns stay empty.
        if let h = try? await store.calls.call(Methods.routeHits), h != hits || counted != generation {
            counted = generation
            var counts: [Int: RuleHit] = [:]
            var peak = h.final.hits
            var named: [String: RuleHit] = [:], placed: [Int: RuleHit] = [:]
            for hit in h.rules {
                peak = max(peak, hit.hits)
                if let name = hit.name { named[name] = named[name] ?? hit } else { placed[Int(hit.index)] = placed[Int(hit.index)] ?? hit }
            }
            // A rule's count is by its name, or by its position when it has none.
            for (o, id) in zip(list, layout.ids) { counts[id] = o.name.map { named[$0] } ?? placed[o.index] }
            if counts != self.counts { self.counts = counts }
            topHits = peak
            hits = h
        }
        now = Date()
    }

    /// An empty patch checks the configuration as it is: what is left are its findings.
    func loadFindings() async {
        // One that is not in use is checked as its file.
        let target: PlanTarget? = store.runs ? nil : .write
        guard let p = try? await store.calls.call(Methods.configPlan, PlanRequest(variant: .patch("[]"), target: target)) else { return }
        found = Dictionary(
            p.findings.filter { $0.policy == "route" }.compactMap { f in layout.ids[safe: Int(f.rule)].map { ($0, f) } }, uniquingKeysWith: { a, _ in a })
        place()
    }

    /// Puts the findings where their rules are.
    private func place() {
        let now = Dictionary(uniqueKeysWithValues: layout.ids.enumerated().compactMap { i, id in found[id].map { (i, $0) } })
        if now != shadowed { shadowed = now }
    }

    /// Shows a rule at its new place, until the kernel says the same.
    func arrange(_ from: Int, to place: RuleLayout.Place) {
        moving = generation
        layout = layout.moving(from, to: place)
        var rules = list
        let rule = rules.remove(at: from)
        rules.insert(rule, at: min(place.at, rules.count))
        for i in rules.indices { rules[i].index = i }
        list = rules
        selection = []
        self.place()
        if editing?.inPlace == true { settle() }
    }

    /// The kernel has moved it, or has not.
    func arranged() async {
        moving = nil
        await reload()
    }

    func loadRuleSets() async {
        guard store.runs else { return }
        if let s = try? await store.calls.call(Methods.ruleSetList) { (ruleSets, setsLoaded) = (s, true) }
        now = Date()
    }

    /// A configuration change: rules, findings and counts all move.
    func reload() async {
        await load()
        if destination != nil { searchChanged() }
    }

    // MARK: Reading

    /// The rule's count: by name, which follows the rule when rules move; an unnamed rule by
    /// its position.
    public func hit(_ o: RuleOrigin) -> RuleHit? {
        guard hits != nil, let id = layout.ids[safe: o.index] else { return nil }
        return counts[id]
    }

    /// The rows the table shows: every rule, or those whose text has the search in it. A
    /// destination does not filter; it marks the rule it reaches.
    public var visible: [RuleOrigin] {
        let q = search.trimmingCharacters(in: .whitespaces).lowercased()
        guard !q.isEmpty, destination == nil else { return list }
        return list.filter {
            "\($0.name ?? "") \(RuleText.conditions($0.rule)) \(RuleText.target($0.rule)) \(comment($0) ?? "")".lowercased().contains(q)
        }
    }

    /// The rule the searched destination reaches; nil for `route.final` or no search.
    public var matchedIndex: Int? { explanation?.matched?.index }

    public var temporaryCount: Int { list.filter { $0.overlay != nil }.count }

    // MARK: Searching

    public private(set) var verifySince: UInt64?
    public private(set) var verifying = false
    public private(set) var observedRoute: String?
    private var verificationTarget: String?
    /// Where the change sent it: going elsewhere, it was taken back or changed since.
    @ObservationIgnored private var verifiedVerdict: Explanation.Verdict?

    /// Read only on request. A route explanation alone is not an observed response.
    public func verifyResponse() async {
        guard let target = verificationTarget, let since = verifySince, !verifying else { return }
        verifying = true
        defer { verifying = false }
        let flow = await FirstConnection.read(store.calls, since: since, target: target)
        guard verifySince == since, destination == target else { return }
        observedRoute = flow.map { L("已收到响应 · ") + $0.route.outbound } ?? L("近期未找到新响应")
    }

    private func endVerification() {
        (verificationTarget, verifySince, observedRoute, verifiedVerdict) = (nil, nil, nil, nil)
    }

    public var needsResolution: Bool { explanation?.verdict == .pending(need: "resolve") }

    /// Only a deliberate request can send a DNS query for a search.
    public func resolveSearch() {
        guard needsResolution else { return }
        searchChanged(resolve: true)
    }

    private func searchChanged(resolve: Bool = false) {
        queryTask?.cancel()
        // Where a destination goes is known of the rules in use.
        let d = store.runs ? RuleText.destination(search) : nil
        if d != verificationTarget { endVerification() }
        destination = d
        explanation = nil
        inSets = nil
        queryError = nil
        guard let d else { return }
        let host = HostPort.split(d).host
        let connection = store.calls
        queryTask = Task { [weak self] in
            if !resolve { try? await Task.sleep(for: .milliseconds(250)) }
            guard !Task.isCancelled else { return }
            let request = Explain(variant: .destination(d), resolve: resolve)
            async let record = Result(catching: { try await connection.call(Methods.routeExplain, request) })
            async let sets = try? connection.call(Methods.ruleSetMatch, RuleSetMatchRequest(target: host))
            let (r, s) = await (record, sets)
            guard let self, !Task.isCancelled, self.destination == d else { return }
            switch r {
            case .success(let v):
                let found = Explanation(record: v, rules: self.list.map(\.rule))
                if self.verifySince != nil {
                    if let sent = self.verifiedVerdict, sent != found.verdict { self.endVerification() } else { self.verifiedVerdict = found.verdict }
                }
                self.explanation = found
            case .failure(let e): self.queryError = KernelStore.message(e)
            }
            self.inSets = s
        }
    }

    // MARK: Actions

    /// Takes back the temporary modification that put this rule here.
    public func revoke(_ o: RuleOrigin) {
        guard let overlay = o.overlay else { return }
        let connection = store.calls
        Task {
            do {
                _ = try await connection.call(Methods.overlayRemove, RemoveOverlay(actor: KernelStore.actor, id: overlay.id))
            } catch {
                store.actionError = L("撤销失败：%@", KernelStore.message(error))
            }
        }
    }

    /// Asks the kernel to download these rule sets again; all remote ones when nil.
    public func update(_ tags: [String]?) {
        let names = tags ?? ruleSets.filter { $0.type == .remote }.map(\.name)
        updating.formUnion(names)
        let connection = store.calls
        Task {
            do {
                ruleSets = try await connection.call(Methods.ruleSetUpdate, RuleSetUpdate(names: tags))
            } catch {
                store.actionError = L("更新规则集失败：%@", KernelStore.message(error))
            }
            updating.subtract(names)
            now = Date()
        }
    }
}

// MARK: - Editing

/// A rule being added, edited or moved, and how the change will be applied.
public struct RuleEditing: Identifiable, Sendable {
    public enum Kind: Equatable, Sendable {
        case new(at: Int)
        case edit(Int)
        case move(from: Int, to: Int)
    }

    public enum Mode: String, CaseIterable, Sendable {
        case write, temporary

        public var label: String {
            switch self {
            case .write: L("写进配置文件")
            case .temporary: TextTable.text(.word, "state_store.overlays")
            }
        }
    }

    public let id = UUID()
    public var kind: Kind
    public var draft: RuleDraft
    /// The rule as it was, to tell whether anything changed.
    public var baseline: String
    public var mode: Mode = .write
    public var duration: RerouteDraft.Duration = .hour
    /// In the details beside the list, which stay once it is saved.
    public var inPlace = false

    public init(
        kind: Kind, draft: RuleDraft, baseline: String, mode: Mode = .write,
        duration: RerouteDraft.Duration = .hour
    ) {
        self.kind = kind
        self.draft = draft
        self.baseline = baseline
        self.mode = mode
        self.duration = duration
    }
}

extension RulesModel {
    /// Rules can be written when the daemon runs from a file.
    public var canWrite: Bool { fromFile }

    /// How a change is applied at first: a rule the file has none of, for a while, unless the
    /// configuration does not run.
    func mode(inFile: Bool = true) -> RuleEditing.Mode {
        !store.runs || (canWrite && inFile && !store.followed) ? .write : .temporary
    }

    /// A new rule at `at`, by default at the end: first match wins, so a rule at the
    /// end changes nothing above it.
    public func beginNew(at: Int? = nil) {
        var d = RuleDraft()
        d.rows = [RuleDraft.Row()]
        d.outbound = store.directOutbound
        let position = min(at ?? list.count, list.count)
        selection = []
        editing = RuleEditing(kind: .new(at: position), draft: d, baseline: "", mode: mode())
    }

    /// An exception for just this host, at the top, initially time-limited.
    public func beginDestination() {
        guard editing == nil, let destination, explanation != nil, generation != nil else { return }
        let host = HostPort.split(destination).host
        var draft = RuleDraft()
        if Reroute.isIP(host) {
            draft.rows = [.init(field: "ip_cidr", text: host + (host.contains(":") ? "/128" : "/32"))]
        } else {
            draft.rows = [.init(field: "domain", text: host)]
        }
        tab = .rules
        selection = []
        editing = RuleEditing(kind: .new(at: 0), draft: draft, baseline: "", mode: .temporary)
        lookup = destination
    }

    public func beginEdit(_ index: Int) {
        guard list.indices.contains(index) else { return }
        let o = list[index]
        var d = RuleDraft(rule: o.rule)
        d.comment = comment(o) ?? ""
        editing = RuleEditing(
            kind: .edit(index), draft: d, baseline: RuleText.canonical(d.rule),
            mode: mode(inFile: o.fileIndex != nil))
    }

    public func beginMove(from: Int, to: Int) {
        guard list.indices.contains(from), list[from].fileIndex != nil, from != to else { return }
        editing = RuleEditing(kind: .move(from: from, to: to), draft: RuleDraft(rule: list[from].rule), baseline: "", mode: mode())
    }

    /// The change being edited, or nil while there is none (nothing edited yet).
    public func change(_ e: RuleEditing) -> RuleChange? {
        guard !stale else { return nil }
        switch e.kind {
        case .new(let at):
            return .insert(list, file: fileRules, at: at, value: e.draft.rule, comment: e.draft.comment.isEmpty ? nil : e.draft.comment, under: adding?.under == true)
        case .edit(let i):
            let comment = e.draft.comment == original?.comment ? nil : e.draft.comment
            guard list.indices.contains(i), RuleText.canonical(e.draft.rule) != e.baseline || comment != nil else { return nil }
            return .replace(list, file: fileRules, at: i, with: e.draft.rule, comment: comment)
        case .move(let from, let to): return .move(list, file: fileRules, from: from, to: to)
        }
    }

    /// Why a change was refused. About a comment, the reason says all; the rest is about the whole configuration.
    static func refusal(_ error: any Error) -> String {
        commentReason(error) ?? KernelStore.message(error)
    }

    static func commentReason(_ error: any Error) -> String? {
        let comments: Set<ReasonCode> = [.rulesCommentedOut, .rulesCommentBetween, .rulesCommentShared, .followReadOnly]
        if let d = (error as? RpcError)?.diagnostics.first(where: { $0.code.map(comments.contains) == true }) { return d.reasonText }
        return nil
    }

    /// What is wrong with the draft, in words.
    public func problem(_ e: RuleEditing) -> String? {
        if let ended = store.ended { return ended }
        if stale { return e.inPlace ? L("这条规则已在别处改过") : L("配置已更新，请取消后重新打开这条规则。") }
        if case .move = e.kind { return nil }
        for row in e.draft.rows {
            if row.values.isEmpty { return L("请补全条件或移除空行") }
            if let index = RuleText.fieldIndex[row.field], case .port = RuleText.fields[index].kind,
               row.values.contains(where: { UInt16($0) == nil }) { return L("请检查端口号") }
        }
        var others = list.compactMap(\.name)
        if case .edit(let i) = e.kind, let name = list[safe: i]?.name, let at = others.firstIndex(of: name) { others.remove(at: at) }
        return e.draft.problem(otherNames: others)
    }

    /// Whether the change can go into the file: the daemon runs from one and the file has
    /// the rule being changed.
    public func writable(_ e: RuleEditing) -> Bool {
        canWrite && change(e)?.write != nil
    }

    /// The draft changed: ask the kernel again once typing pauses.
    public func schedulePreview() {
        previewTask?.cancel()
        checking = false
        preview = nil
        accepted = false
        previewError = nil
        guard let e = editing, problem(e) == nil, let c = change(e) else {
            return
        }
        // A temporary rule can shift every numeric index relative to the file.
        let write = e.mode == .write ? c.write : nil
        let patch = RuleChange.json(write ?? c.overlay)
        let runs = store.runs
        let target: PlanTarget = write == nil ? .overlay : store.isManaged ? .takeover : .write
        checking = true
        let connection = store.calls
        let id = e.id
        previewTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(300))
            guard !Task.isCancelled else { return }
            var result: RoutePreview?
            var base: UInt64?
            var failure: String?
            do {
                let request = PlanRequest(variant: .patch(patch), target: target)
                if runs {
                    result = try await connection.call(Methods.routePreview, request)
                    base = result?.baseGeneration
                } else {
                    // No connection went by these rules.
                    base = try await connection.call(Methods.configPlan, request).baseGeneration
                }
            } catch {
                failure = Self.refusal(error)
            }
            guard let self, !Task.isCancelled, self.editing?.id == id else { return }
            // The change is known here in a moment; read, it previews again.
            if let base, base != self.editGeneration { await self.loadConfig() }
            guard !Task.isCancelled, self.editing?.id == id else { return }
            self.checking = false
            if let base, base != self.editGeneration {
                self.previewError = L("配置已更新，请重新预演。")
                return
            }
            self.preview = result
            self.accepted = failure == nil
            self.previewError = failure
        }
    }

    /// Applies the change being edited: into the file or as a temporary modification.
    public func commit(_ mode: RuleEditing.Mode? = nil) {
        guard !committing, !stale else { return }
        if let mode { editing?.mode = mode }
        guard let e = editing, problem(e) == nil, let c = change(e) else { return }
        if checking || !accepted || previewError != nil { return }
        let verifyingTarget = lookup
        commitError = nil
        if e.mode == .write && store.isManaged {
            saving = false
            return takeOver(c, doing: Self.summary(e), failed: { ($0.commitError, $0.leaving) = ($1, nil) }, then: { await $0.saved(e, verifying: verifyingTarget) })
        }
        let note = Self.summary(e)
        let overlayNote = Self.overlayNote(e)
        let base = generation
        committing = true
        Task {
            do {
                let made = try await apply(c, mode: e.mode, duration: e.duration, note: note, overlayNote: overlayNote, base: base)
                await saved(e, verifying: verifyingTarget)
                if e.inPlace, let made { await tell(e.isNew ? L("已添加") : L("已保存"), undoing: base, made: made) }
            } catch {
                commitError = Self.refusal(error)
                leaving = nil
            }
            (committing, saving) = (false, false)
        }
    }

    private func saved(_ e: RuleEditing, verifying target: String?) async {
        verificationTarget = target
        verifySince = target == nil ? nil : UInt64(Date().timeIntervalSince1970 * 1000)
        observedRoute = nil
        verifiedVerdict = nil
        if editing?.id == e.id, !e.inPlace {
            editing = nil
            selection = []
        }
        // The event of the change may have come before the answer did.
        await reload()
        if e.inPlace { savedInPlace(e) }
    }

    /// Writes into a provider's configuration, which is the user's own from then on.
    func takeOver(
        _ c: RuleChange, doing: String, replacing overlays: [UInt64] = [], failed: @escaping @MainActor (RulesModel, String) -> Void,
        then: @escaping @MainActor (RulesModel) async -> Void = { await $0.reload() }
    ) {
        guard let generation, let ops = c.write else { return failed(self, KernelStore.message(RuleConflict())) }
        store.requestTakeover(with: ops, base: generation, doing: doing, policy: .disconnect, replacing: overlays) { [weak self] in
            if let self { failed(self, $0) }
        } then: { [weak self] in
            if let self { await then(self) }
        }
    }

    /// The version of the configuration a write made; a temporary change says itself how to take it back.
    @discardableResult
    func apply(_ c: RuleChange, mode: RuleEditing.Mode, duration: RerouteDraft.Duration, note: String, overlayNote: String? = nil, base: UInt64?) async throws -> UInt64? {
        let connection = store.calls
        guard let base, base == generation, mode != .write || c.write != nil else { throw RuleConflict() }
        if mode == .write, let ops = c.write {
            return try await connection.call(
                Methods.configWrite, WritePatch(actor: KernelStore.actor, baseGeneration: base, basePath: path, connectionPolicy: .disconnect, patch: RuleChange.json(ops))).generation
        } else {
            try await store.modify(overlayNote, RuleChange.json(c.overlay), for: duration, base: base, policy: .disconnect, saying: "\(note) · \(duration.label)")
            return nil
        }
    }

    /// Only names, positions and routing values travel with the temporary change.
    private static func overlayNote(_ e: RuleEditing) -> String {
        let name = e.draft.name.trimmingCharacters(in: .whitespaces)
        let to = e.draft.action == .reject ? "reject" : e.draft.outbound
        switch e.kind {
        case .new(let at): return "+ \(name.isEmpty ? "#\(at + 1)" : name) → \(to)"
        case .edit(let i): return "~ \(name.isEmpty ? "#\(i + 1)" : name) → \(to)"
        case .move(let from, let to): return "#\(from + 1) → #\(to + 1)"
        }
    }

    private static func summary(_ e: RuleEditing) -> String {
        let name = e.draft.name.trimmingCharacters(in: .whitespaces)
        let label = name.isEmpty ? RuleText.conditions(e.draft.rule) : name
        switch e.kind {
        case .new: return L("新增规则「%@」", label)
        case .edit: return L("修改规则「%@」", label)
        case .move(_, let to): return L("规则「%@」移到第 %@ 条", label, to + 1)
        }
    }

    /// Turns a rule of the file on or off, written straight into the file. `told`: says so
    /// at the foot of the page, with the way back.
    public func setEnabled(_ o: RuleOrigin, _ on: Bool, told: Bool = false) {
        guard !undoing, canWrite, o.fileIndex != nil, o.disabled == on, list[safe: o.index] == o else { return }
        let base = generation
        var d = RuleDraft(rule: o.rule)
        d.disabled = !on
        let c = RuleChange.replace(list, file: fileRules, at: o.index, with: d.rule)
        let failure = L("%@失败：", on ? L("启用") : L("停用"))
        if store.isManaged {
            return takeOver(c, doing: L("%@规则「%@」", on ? L("启用") : L("停用"), o.name ?? RuleText.conditions(o.rule)), failed: { $0.store.actionError = failure + $1 })
        }
        Task {
            do {
                let made = try await apply(c, mode: .write, duration: .hour, note: "", base: base)
                await written()
                if told, let made { await tell(on ? L("已启用") : L("已停用"), undoing: base, made: made) }
            } catch {
                store.actionError = failure + KernelStore.message(error)
            }
        }
    }

    /// A write to the configuration in use comes back as an event.
    func written() async {
        if !store.runs { await reload() }
    }

    /// Whether the rule can be removed for good.
    public func removable(_ o: RuleOrigin) -> Bool { canWrite && o.fileIndex != nil }

    /// Removes a rule: from the file, or for a while as a temporary modification.
    public func remove(_ o: RuleOrigin, mode: RuleEditing.Mode, duration: RerouteDraft.Duration = .hour, told: Bool = false) {
        guard !undoing else { return }
        guard list[safe: o.index] == o else { store.actionError = L("规则已更新，请重新选择。"); return }
        let base = generation
        let c = RuleChange.remove(list, file: fileRules, at: o.index)
        let label = o.name ?? RuleText.conditions(o.rule)
        if mode == .write && store.isManaged {
            return takeOver(c, doing: L("删除规则「%@」", label), failed: { $0.store.actionError = L("删除失败：%@", $1) })
        }
        Task {
            do {
                let made = try await apply(c, mode: mode, duration: duration, note: L("去掉规则「%@」", label), overlayNote: "− \(o.name ?? "#\(o.index + 1)")", base: base)
                await written()
                if told, let made { await tell(L("已删除"), undoing: base, made: made) }
            } catch {
                store.actionError = L("删除失败：%@", KernelStore.message(error))
            }
        }
    }

    /// Choices for a rule's outbound: groups first, then the rest by name.
    public var outbounds: [String] {
        let types = store.summary.types
        let groups = store.allGroups
        let rest = types.keys.filter { !groups.contains($0) }.sorted()
        return groups + rest
    }
}

struct RuleConflict: LocalizedError {
    var errorDescription: String? { L("规则已更新，请重新检查。") }
}

extension Array {
    public subscript(safe i: Int) -> Element? { indices.contains(i) ? self[i] : nil }
}

extension Result where Failure == any Error {
    init(catching body: () async throws -> Success) async {
        do { self = .success(try await body()) } catch { self = .failure(error) }
    }
}
