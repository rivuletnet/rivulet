import Foundation
import Observation
import RivuletControl

/// A node, group or endpoint being added or edited in the nodes page's inspector.
public struct ComponentEditing: Identifiable, Sendable {
    public let id = UUID()
    /// The name it had; nil for a new one.
    public var original: String?
    public var kind: Catalog.TypeSpec.Kind
    public var value: [String: JSONValue]
    /// Which groups it should be in.
    public var memberOf: [String: Bool]
    /// Where the Mac directory should return after creating a node.
    public var creationScope: NodeScope?
    public var mode: RuleEditing.Mode = .write
    public var duration: RerouteDraft.Duration = .hour
    /// The value and memberships as they were, to tell whether anything changed.
    var baseline: String

    public var name: String { value["name"]?.stringValue ?? "" }
    public var type: String { value["type"]?.stringValue ?? (kind == .group ? "selector" : "") }

    var fingerprint: String {
        RuleText.canonical(.object(value)) + RuleText.canonical(.object(memberOf.mapValues(JSONValue.bool)))
    }
    public var changed: Bool { original == nil || fingerprint != baseline }

    public init(
        original: String?, kind: Catalog.TypeSpec.Kind, value: [String: JSONValue], memberOf: [String: Bool],
        creationScope: NodeScope? = nil, mode: RuleEditing.Mode = .write, duration: RerouteDraft.Duration = .hour, baseline: String
    ) {
        self.original = original
        self.kind = kind
        self.value = value
        self.memberOf = memberOf
        self.creationScope = creationScope
        self.mode = mode
        self.duration = duration
        self.baseline = baseline
    }
}

/// The nodes page's data: the configuration as in effect and as in the file (for writing),
/// and the component in the inspector. Unfinished edits survive page switches.
@MainActor @Observable
public final class NodesModel {
    /// A destination chosen in the configuration overview, consumed once on entry.
    public var initialScope: NodeScope?
    /// Opens something once the configuration is read (`openAddition`, `openSettings`).
    @ObservationIgnored private var opening: ((NodesModel) -> Void)?
    /// The source open is this device's own, which is not in effect: that name is nothing's,
    /// or something of the followed device's.
    public private(set) var ownSource: String?
    /// The node or group selected, shown in the inspector.
    public var selection: String? {
        didSet { if selection != oldValue { selectionChanged() } }
    }
    public var editing: ComponentEditing? {
        didSet {
            if editing?.id != oldValue?.id {
                inspectorStale = false
                schedulePlan()
            }
        }
    }
    public private(set) var plan: RivuletControl.Preview?
    public private(set) var planError: String?
    public private(set) var previewTooLarge = false
    public private(set) var committing = false
    public private(set) var commitError: String?
    public private(set) var effective: JSONValue = .null
    /// As the file has it, or will once a change makes a provider's configuration the user's own.
    public private(set) var file: JSONValue = .null
    public private(set) var fromFile = false
    /// Node sources' state and what their cleaning did (`subscription.list`).
    public private(set) var subscriptions: [SubscriptionStatus] = []
    /// By source, its nodes that failed all week and the step that drops them (`insight.nodes`).
    public private(set) var failing: [String: InsightNodeSuggestion] = [:]
    /// Saving a source's settings or removing it, and why it failed.
    public private(set) var sourceSaving = false
    public private(set) var sourceError: String?
    /// Sources being updated.
    public private(set) var updating: Set<String> = []
    /// The node source selected: its nodes and cleaning in the inspector.
    public var sourceTab: SourceTab = .nodes
    /// The cleaning steps being edited, for the selected source.
    public var cleaning: [CleaningStep] = [] {
        didSet { if cleaning != oldValue { schedulePreview() } }
    }
    /// What the edited steps do to the source's last content (`subscription.preview`).
    public private(set) var preview: CleaningPreview?
    /// Why the kernel could not run the edited steps, such as a pattern it does not accept.
    public private(set) var previewError: String?
    @ObservationIgnored private var previewTask: Task<Void, Never>?
    /// The steps the edit started from.
    @ObservationIgnored private var cleaningBase: [ProcessStep] = []
    public private(set) var savingCleaning = false
    public private(set) var cleaningError: String?
    @ObservationIgnored private var generation: UInt64?
    @ObservationIgnored private var filePath: String?
    @ObservationIgnored private var read = 0
    @ObservationIgnored private var appliedRead = 0
    private struct SourceChange {
        let tag: String
        let base: JSONValue?
        let baseGroups: [String: Bool]
        var value: [String: JSONValue]
        var groups: [String: Bool]
        var changed: Bool { value != base?.objectValue || groups != baseGroups }
    }
    private var sourceChange: SourceChange?
    public private(set) var inspectorStale = false

    public var inspectorBusy: Bool { committing || sourceSaving || savingCleaning || store.managedBusy }
    public var inspectorDirty: Bool {
        if let edit = editing { return edit.changed }
        return sourceChange != nil || (selection != nil && cleaningEdited)
    }

    public func sourceDraft(_ tag: String) -> [String: JSONValue] {
        if let sourceChange, sourceChange.tag == tag { return sourceChange.value }
        return sourceValue(tag)?.objectValue ?? [:]
    }

    /// The followed device's groups, which have no editor here, and whether each takes the
    /// source; none in a configuration of this device's own.
    public func sourceGroups(_ tag: String) -> [String: Bool] {
        if let sourceChange, sourceChange.tag == tag { return sourceChange.groups }
        return Self.sourceGroups(tag, in: file, effective: effective)
    }

    private static func sourceGroups(_ tag: String, in file: JSONValue, effective: JSONValue) -> [String: Bool] {
        FollowedFile.follows(file) ? FollowedFile.memberOf(tag, "subscriptions", in: file, effective: effective) : [:]
    }

    public func changeSource(_ tag: String, to value: [String: JSONValue]? = nil, groups: [String: Bool]? = nil) {
        let now = sourceGroups(tag)
        var change = sourceChange.flatMap { $0.tag == tag ? $0 : nil }
            ?? SourceChange(tag: tag, base: sourceValue(tag), baseGroups: now, value: sourceDraft(tag), groups: now)
        if let value { change.value = value }
        if let groups { change.groups = groups }
        sourceChange = change.changed ? change : nil
        sourceError = nil
    }

    /// Gives up whatever is being edited.
    func discardDraft() {
        resetSource()
        resetCleaning()
        editing = nil
        selection = nil
    }

    public func resetSource() {
        sourceChange = nil
        sourceError = nil
        inspectorStale = false
    }
    // A temporary rule can shift every subsequent index relative to the file.
    // Freeze both the destination and its base before crossing an await.
    private struct EditPatch: Equatable {
        let target: PlanTarget
        let operations: [JSONValue]
        let generation: UInt64
        let path: String?
    }

    @ObservationIgnored private var planned: EditPatch?
    @ObservationIgnored private var planTask: Task<Void, Never>?
    @ObservationIgnored private var selectAfterReload: String?
    /// After saving, the editor shows the component as saved (the macOS inspector). The
    /// iOS editor is a pushed page that goes back instead.
    @ObservationIgnored public var reopenAfterSave = true

    @ObservationIgnored public let store: KernelStore

    public init(store: KernelStore) {
        self.store = store
    }

    public enum SourceTab: String, CaseIterable, Sendable {
        case nodes, cleaning, settings
        public var title: String {
            switch self {
            case .nodes: TextTable.text(.objectKind, "node")
            case .cleaning: "清洗"
            case .settings: "设置"
            }
        }
    }

    func attach() {
        // Restart suspended drafts only. An edit started during the load may
        // already be validating an immediate save when the read completes.
        if editing?.changed == true { schedulePlan() }
        if cleaningEdited { schedulePreview() }
        Task { await load() }
    }
    func detach() {
        store.cachedInventory = nil
        planTask?.cancel()
        previewTask?.cancel()
    }

    func load() async {
        // Nothing else reads a configuration that does not run for its store.
        if !store.runs { await store.loadConfig() }
        async let s: Void = loadSubscriptions()
        read += 1
        let ticket = read
        if let v = try? await store.calls.call(Methods.configGet), ticket > appliedRead {
            appliedRead = ticket
            let base = ChangeBase(v).config
            let switchedFile = filePath != v.file.path
            if inspectorDirty && !inspectorBusy {
                if switchedFile {
                    inspectorStale = true
                } else if let change = sourceChange,
                          Cleaning.source(change.tag, in: base) != change.base
                              || Self.sourceGroups(change.tag, in: base, effective: v.config) != change.baseGroups {
                    inspectorStale = true
                } else if let tag = editing?.original, editing?.kind != .group, editing?.creationScope == nil,
                          component(tag)?.value != Self.component(tag, in: v.config, file: base)?.value {
                    inspectorStale = true
                }
            }
            filePath = v.file.path
            effective = v.config
            file = base
            fromFile = v.file.fromFile
            generation = v.generation
            // Nothing is changed for a while where nothing runs.
            if !store.runs, editing?.mode == .temporary { editing?.mode = .write }
            // A button or text field may still hold a binding to one of these row IDs.
            if !cleaningEdited, switchedFile || (source.map(savedSteps) ?? []) != cleaningBase { resetCleaning() }
            if let open = opening {
                opening = nil
                open(self)
            }
        }
        await s
    }

    func loadSubscriptions() async {
        if let list = try? await store.calls.call(Methods.subscriptionList) { subscriptions = list }
    }

    /// A configuration change: reread, and show the component just saved as it is now.
    func reload() async {
        let path = filePath
        await load()
        if let tag = selectAfterReload {
            selectAfterReload = nil
            if reopenAfterSave {
                selection = tag
                if editing == nil { beginEdit(tag) }
            }
        } else if let e = editing, !e.changed, let tag = e.original {
            openEditor(tag, keeping: path == filePath ? e : nil)
        }
    }

    /// Opens what was added here to a followed configuration and has no effect, as this
    /// device's file has it: the name may be one of the other device's now.
    public func openAddition(_ l: FollowLeftOut) {
        guard file != .null else {
            opening = { $0.openAddition(l) }
            return
        }
        guard !inspectorDirty && !inspectorBusy else { return }
        selection = nil
        editing = nil
        switch l.kind {
        case .subscription:
            guard sourceValue(l.name) != nil else { return }
            // Without its group only, it is in effect all the same.
            ownSource = l.cause == .groupGone ? nil : l.name
            sourceTab = .settings
        default:
            guard FollowedFile.node(l.name, in: file) != nil else { return }
        }
        selection = l.name
    }

    /// Opens where the subscription `name` is changed.
    func openSettings(_ name: String) {
        guard file != .null else {
            opening = { $0.openSettings(name) }
            return
        }
        guard !inspectorDirty && !inspectorBusy, sourceValue(name) != nil else { return }
        selection = nil
        editing = nil
        sourceTab = .settings
        selection = name
    }

    /// Whether the node `tag` of the file is not the one in effect, if any is, by that name.
    public func withoutEffect(_ tag: String) -> Bool {
        FollowedFile.node(tag, in: file) != nil
            && store.follow?.leftOut?.contains { $0.kind == .node && $0.name == tag && $0.cause != .groupGone } == true
    }

    private func selectionChanged() {
        if selection != ownSource { ownSource = nil }
        resetSource()
        if cleaningEdited { resetCleaning() }
        if source != nil {
            editing = nil
            resetCleaning()
            return
        }
        guard let tag = selection else {
            if editing?.original != nil { editing = nil }
            return
        }
        if editing?.original == tag { return }
        beginEdit(tag)
    }

    // MARK: Reading

    public var catalog: Catalog { store.catalog }

    /// Components as in effect: nodes, groups, then endpoints. A node added here to a followed
    /// configuration is as the file has it: it may have no effect, or share its name with one
    /// of the other device's.
    func component(_ name: String) -> (value: JSONValue, kind: Catalog.TypeSpec.Kind)? {
        Self.component(name, in: effective, file: file)
    }

    private static func component(_ name: String, in effective: JSONValue, file: JSONValue) -> (value: JSONValue, kind: Catalog.TypeSpec.Kind)? {
        if let own = FollowedFile.node(name, in: file) { return (own, .node) }
        for kind in Catalog.TypeSpec.Kind.allCases {
            if let c = effective[kind.section]?.arrayValue?.first(where: { Profile.name($0) == name }) { return (c, kind) }
        }
        return nil
    }

    public func inFile(_ name: String) -> Bool {
        Profile.componentSections.contains { key in file[key]?.arrayValue?.contains { Profile.name($0) == name } == true }
    }

    /// Every name in effect: components and node sources share them.
    public var tags: Set<String> { Profile.names(effective) }

    /// Groups in effect, in configuration order.
    public var groupTags: [String] { Profile.groups(effective).compactMap(Profile.name) }

    /// Names a reference field (`detour`) or a group can name, but not `name` itself.
    public func referable(except name: String?) -> [String] {
        store.summary.components.map(\.name).filter { $0 != name }
    }

    /// Node types, in the schema's order; the first is the default for a new node.
    public var nodeTypes: [Catalog.TypeSpec] { catalog.ofRole(.node) }

    // MARK: Editing

    /// Drops the edit's changes: back to the component as it is, or no new one.
    public func revert() {
        commitError = nil
        if let tag = editing?.original {
            beginEdit(tag)
        } else {
            editing = nil
            selection = nil
        }
    }

    /// How a change is applied at first: what the file does not have, for a while, unless the
    /// configuration does not run.
    private func mode(inFile: Bool = true) -> RuleEditing.Mode {
        !store.runs || (fromFile && inFile) ? .write : .temporary
    }

    public func beginEdit(_ tag: String) {
        openEditor(tag, keeping: nil)
    }

    /// Keep pending input bound to the same edit across unrelated configuration changes.
    private func openEditor(_ tag: String, keeping current: ComponentEditing?) {
        guard let (value, kind) = component(tag), case .object(let o) = value else {
            editing = nil
            return
        }
        let memberOf = FollowedFile.node(tag, in: file) == nil
            ? Dictionary(uniqueKeysWithValues: groupTags.map { g in (g, store.members(g).contains(tag)) })
            : FollowedFile.memberOf(tag, "members", in: file, effective: effective)
        let mode = mode(inFile: inFile(tag))
        if let current, current.kind == kind, current.value == o, current.memberOf == memberOf, current.mode == mode { return }
        var e = ComponentEditing(original: tag, kind: kind, value: o, memberOf: memberOf, mode: mode, baseline: "")
        e.baseline = e.fingerprint
        editing = e
    }

    /// Start in the current group. Callers without a directory keep their first-group default.
    public func beginNewNode(type: String? = nil, in scope: NodeScope? = nil) {
        guard let spec = type.flatMap(catalog.spec) ?? nodeTypes.first else { return }
        let tag = Self.uniqueTag(spec.type, taken: tags)
        var memberOf = Dictionary(uniqueKeysWithValues: groupTags.map { ($0, false) })
        if case .group(let group) = scope {
            if memberOf[group] != nil { memberOf[group] = true }
        } else if scope == nil, let first = groupTags.first {
            memberOf[first] = true
        }
        selection = nil
        editing = ComponentEditing(
            original: nil, kind: spec.kind, value: catalog.newComponent(spec, name: tag), memberOf: memberOf, creationScope: scope,
            mode: mode(), baseline: "")
    }

    /// A new node with the settings of `template` (another type can be chosen before
    /// saving; the fields both types have stay), in the same groups.
    public func beginNewNode(template: String, in scope: NodeScope? = nil) {
        guard let (value, kind) = component(template), case .object(var o) = value else { return }
        o["name"] = .string(Self.uniqueTag(template, taken: tags))
        let memberOf = Dictionary(uniqueKeysWithValues: groupTags.map { g in (g, store.members(g).contains(template)) })
        selection = nil
        editing = ComponentEditing(
            original: nil, kind: kind, value: o, memberOf: memberOf, creationScope: scope, mode: mode(), baseline: "")
    }

    /// A new group with the given members.
    public func beginNewGroup(members: [String] = []) {
        guard let spec = catalog.ofRole(.group).first else { return }
        var value = catalog.newComponent(spec, name: Self.uniqueTag("group", taken: tags))
        value["members"] = .array(members.map(JSONValue.string))
        selection = nil
        editing = ComponentEditing(
            original: nil, kind: .group, value: value, memberOf: [:], mode: mode(), baseline: "")
    }

    /// Switches the edited node's type, keeping the fields both types have.
    public func setType(_ type: String) {
        guard var e = editing, let next = catalog.spec(type), type != e.type else { return }
        let fields = Set((next.primary + next.more).map(\.name))
        var kept = catalog.newComponent(next, name: e.name)
        for (k, v) in e.value where k != "type" && fields.contains(k) { kept[k] = v }
        e.value = kept
        editing = e
        schedulePlan()
    }

    /// `naive`, `naive-2`, … the first name not taken.
    nonisolated static func uniqueTag(_ base: String, taken: Set<String>) -> String {
        if !taken.contains(base) { return base }
        var i = 2
        while taken.contains("\(base)-\(i)") { i += 1 }
        return "\(base)-\(i)"
    }

    /// What stops saving, in words.
    public func problem(_ e: ComponentEditing) -> String? {
        if let ended = store.ended { return ended }
        if inspectorStale { return "配置已更改，请还原后重新编辑" }
        var taken = tags
        // One added here may have no effect.
        if FollowedFile.follows(file) { taken.formUnion(Profile.names(file)) }
        if let o = e.original { taken.remove(o) }
        var fields = e.value
        if e.kind == .group {
            if fields["type"] == nil { fields["type"] = .string("selector") }
            let revision = GroupRevision(e)
            if let reason = revision.problem(in: effective) { return reason }
            if revision.renamed, let old = e.original, inFile(old), Profile.names(file).contains(revision.tag) {
                return "配置文件中已有「\(revision.tag)」"
            }
        }
        if let p = ComponentCheck.problem(fields, original: e.original, taken: taken, catalog: catalog) { return p }
        return nil
    }

    /// The change as patch operations: against the configuration in effect, and against the
    /// file when the component is there (or is new).
    public func change(_ e: ComponentEditing) -> RuleChange? {
        guard e.changed else { return nil }
        let value = JSONValue.object(e.value.merging(["name": .string(e.name.trimmingCharacters(in: .whitespaces))]) { _, n in n })
        let overlay = ComponentChange.save(value, kind: e.kind, original: e.original, memberOf: e.memberOf, in: effective, catalog: catalog)
        if FollowedFile.follows(file) {
            // Its groups are the other device's; only nodes are added and changed here.
            let ours = e.kind == .node && (e.original.map(inFile) ?? true)
            return RuleChange(overlay: overlay, write: ours ? FollowedFile.save(value, original: e.original, memberOf: e.memberOf, in: file) : nil)
        }
        let writable = e.original.map(inFile) ?? true
        let write = writable
            ? ComponentChange.save(value, kind: e.kind, original: e.original, memberOf: e.memberOf, in: file, catalog: catalog) : nil
        return RuleChange(overlay: overlay, write: write)
    }

    /// Whether the change can go into the file.
    public func writable(_ e: ComponentEditing) -> Bool { fromFile && change(e)?.write != nil }

    private func patch(for edit: ComponentEditing) -> EditPatch? {
        guard let generation, let change = change(edit) else { return nil }
        if edit.mode == .write {
            guard fromFile, let ops = change.write else { return nil }
            return EditPatch(target: store.isManaged ? .takeover : .write, operations: ops, generation: generation, path: filePath)
        }
        return EditPatch(target: .overlay, operations: change.overlay, generation: generation, path: filePath)
    }

    /// Asks the kernel what the change would do (and whether the result is valid) once
    /// typing pauses.
    public func schedulePlan() {
        startPlan(debounced: true)
    }

    private func startPlan(debounced: Bool) {
        planTask?.cancel()
        planTask = nil
        planned = nil
        previewTooLarge = false
        commitError = nil
        plan = nil
        planError = nil
        guard let edit = editing else { return }
        let connection = store.calls
        planTask = Task { [weak self] in
            if debounced { try? await Task.sleep(for: .milliseconds(400)) }
            guard !Task.isCancelled, let self, self.matchesDraft(edit),
                  self.problem(edit) == nil, let patch = self.patch(for: edit) else { return }
            let request = PlanRequest(variant: .patch(RuleChange.json(patch.operations)), target: patch.target)
            do {
                let result = try await connection.call(Methods.configPlan, request)
                guard !Task.isCancelled, self.matchesDraft(edit) else { return }
                guard result.baseGeneration == patch.generation, self.generation == patch.generation, self.filePath == patch.path else {
                    self.planError = "配置已更新，请重新检查本次修改"
                    return
                }
                self.planned = patch
                self.plan = result
            } catch {
                guard !Task.isCancelled, self.matchesDraft(edit) else { return }
                if edit.kind == .group || edit.creationScope != nil, let rpc = error as? RpcError, rpc.code == ErrorCode.messageTooLarge,
                   self.generation == patch.generation, self.filePath == patch.path {
                    self.planned = patch
                    self.previewTooLarge = true
                }
                self.planError = KernelStore.message(error)
            }
        }
    }

    /// Save can arrive before SwiftUI's onChange, or while the delayed preview is waiting.
    /// Only an accepted plan for the same edit and configuration can proceed.
    public func prepareEditorSave(_ request: ComponentEditing) async -> Bool {
        guard request.kind == .group || request.creationScope != nil, request.id == editing?.id, !committing, request.changed,
              problem(request) == nil, let patch = patch(for: request) else { return false }
        if canConfirmLargePreview(request) {
            editing = request
            return false
        }
        let needsPlan = !matchesDraft(request) || plan == nil || planned != patch
        editing = request
        if needsPlan {
            startPlan(debounced: false)
            await planTask?.value
        }
        guard !Task.isCancelled, matchesDraft(request), !committing else { return false }
        if plan == nil && planError == nil { planError = "配置已更新，请重新检查本次修改" }
        return plan != nil && planError == nil && planned == patch && patch.generation == generation && patch.path == filePath
    }

    private func matchesDraft(_ request: ComponentEditing) -> Bool {
        editing?.id == request.id && editing?.mode == request.mode
            && editing?.value == request.value && editing?.memberOf == request.memberOf
    }

    /// A full preview can exceed the RPC limit for a tiny patch on a large subscription.
    /// The kernel always validates the write. Never offer this path for a rejected config.
    public func canConfirmLargePreview(_ request: ComponentEditing) -> Bool {
        previewTooLarge && !committing && (request.kind == .group || request.creationScope != nil)
            && matchesDraft(request) && problem(request) == nil && planned != nil && planned == patch(for: request)
    }

    /// A subscription cannot acquire a local node. Return to a group containing
    /// the new node, or to All Nodes if no group was chosen.
    package func destination(for edit: ComponentEditing) -> NodeScope {
        if case .group(let current) = edit.creationScope, edit.memberOf[current] == true, groupTags.contains(current) {
            return .group(current)
        }
        if let first = groupTags.first(where: { edit.memberOf[$0] == true }) { return .group(first) }
        return .all
    }

    public func commit(_ mode: RuleEditing.Mode, returnToGroup: Bool = false) {
        guard !committing, var e = editing, problem(e) == nil else { return }
        e.mode = mode
        guard let patch = patch(for: e) else { return }
        commitError = nil
        let note = e.original == nil ? "新增「\(e.name)」" : "修改「\(e.original!)」"
        if patch.target == .takeover {
            store.requestTakeover(with: patch.operations, base: patch.generation, doing: note) { [weak self] in
                self?.commitError = $0
            } then: { [weak self] in
                await self?.saved(e, returnToGroup: returnToGroup)
            }
            return
        }
        committing = true
        Task {
            do {
                try await apply(patch, duration: e.duration, note: note)
                await saved(e, returnToGroup: returnToGroup)
            } catch {
                commitError = KernelStore.message(error)
            }
            committing = false
        }
    }

    private func saved(_ e: ComponentEditing, returnToGroup: Bool) async {
        let name = e.name.trimmingCharacters(in: .whitespacesAndNewlines)
        if (returnToGroup && e.kind == .group) || e.creationScope != nil {
            await load()
            await store.loadConfig()
            await store.loadState()
            if editing?.id == e.id {
                initialScope = e.kind == .group ? .group(name) : destination(for: e)
                selection = nil
                editing = nil
            }
        } else {
            selectAfterReload = name
            if editing?.id == e.id { editing = nil }
            await reload()
        }
    }

    private func apply(_ patch: EditPatch, duration: RerouteDraft.Duration, note: String) async throws {
        let connection = store.calls
        let text = RuleChange.json(patch.operations)
        if patch.target == .write {
            _ = try await connection.call(
                Methods.configWrite, WritePatch(actor: KernelStore.actor, baseGeneration: patch.generation, basePath: patch.path, patch: text))
        } else {
            _ = try await connection.call(
                Methods.overlayAdd,
                NewOverlay(
                    actor: KernelStore.actor, baseGeneration: patch.generation, expiresInMs: duration.milliseconds, note: note,
                    patch: text))
        }
    }

    // MARK: Deleting

    /// Deleting `tag`: from the configuration in effect, and one without effect, a node added to
    /// a followed configuration, from its file.
    private func removal(_ tag: String, kind: Catalog.TypeSpec.Kind, from config: JSONValue) -> ComponentRemoval {
        ComponentRemoval(tag, section: kind.section, in: config, catalog: catalog)
    }

    private func removal(_ tag: String) -> ComponentRemoval {
        // Only another node added here can name one without effect.
        removal(tag, kind: component(tag)?.1 ?? .node, from: withoutEffect(tag) ? .object(["nodes": .array(Profile.nodes(file))]) : effective)
    }

    /// Whether `tag` is a node source, whose own group has no entry of its own.
    public func isSource(_ tag: String) -> Bool { ownSource == tag || store.summary.subscriptions.contains(tag) }

    /// Why a component or a node source cannot be deleted; empty when it can.
    public func deleteProblem(_ tag: String) -> [String] { isSource(tag) ? sourceRemoval(tag)?.places ?? [] : removal(tag).places }

    public func canWriteDelete(_ tag: String) -> Bool { fromFile && inFile(tag) }

    /// What deleting `tag` does, or what stops it.
    public func deleteMessage(_ tag: String) -> String {
        isSource(tag) ? sourceRemoval(tag)?.says ?? TextTable.text(.message, "remove_nodes") : removal(tag).says
    }

    public func delete(_ tag: String, mode: RuleEditing.Mode, duration: RerouteDraft.Duration = .hour) {
        guard let generation, let (_, kind) = component(tag) else { return }
        let write = mode == .write && canWriteDelete(tag)
        let ops = write && FollowedFile.follows(file)
            ? FollowedFile.remove(tag, in: file)
            : removal(tag, kind: kind, from: write ? file : effective).ops
        if write && store.isManaged {
            let source = store.summary.subscriptions.contains(tag) ? tag : nil
            store.requestTakeover(with: ops, base: generation, doing: "删除「\(tag)」", removing: source) { [weak self] in
                self?.store.actionError = "删除失败：\($0)"
            } then: { [weak self] in
                await self?.deleted(tag)
            }
            return
        }
        let patch = EditPatch(target: write ? .write : .overlay, operations: ops, generation: generation, path: filePath)
        Task {
            do {
                try await apply(patch, duration: duration, note: TextTable.text(.message, "history_source_removed/unknown", ["name": tag]))
                await deleted(tag)
            } catch {
                store.actionError = "删除失败：\(KernelStore.message(error))"
            }
        }
    }

    private func deleted(_ tag: String) async {
        if selection == tag { selection = nil }
        if editing?.original == tag { editing = nil }
        await reload()
    }
}

// MARK: - Node sources

extension NodesModel {
    /// The selected node source, when the selection is one.
    public var source: String? {
        guard let tag = selection, ownSource == tag || store.summary.subscriptions.contains(tag) || sourceChange?.tag == tag || cleaningEdited else { return nil }
        return tag
    }

    public func status(_ tag: String) -> SubscriptionStatus? { subscriptions.first { $0.name == tag } }

    /// The source's steps as in effect.
    public func savedSteps(_ tag: String) -> [ProcessStep] { Cleaning.steps(Cleaning.source(tag, in: effective)) }

    /// Whether the steps were edited since they were read.
    public var cleaningEdited: Bool { cleaning.map(\.step) != cleaningBase }

    /// Each step's effect on the last content: as the kernel last ran the saved steps, or
    /// as it previewed the edited ones. A step edited since the last preview has none until
    /// the next one comes.
    public func effects(_ tag: String) -> [ProcessEffect?] {
        if cleaningEdited, let p = preview, p.name == tag {
            return Cleaning.effects(saved: p.steps, draft: cleaning, effects: p.effects)
        }
        return Cleaning.effects(saved: savedSteps(tag), draft: cleaning, effects: status(tag)?.process ?? [])
    }

    /// Runs the edited steps on the source's last content a moment after the last edit
    /// (`subscription.preview`: nothing is downloaded or written). Steps after one that is
    /// not complete yet are left out.
    func schedulePreview() {
        previewTask?.cancel()
        // The kernel tries steps on what the source in use downloaded.
        guard store.runs, let tag = source, cleaningEdited else {
            preview = nil
            previewError = nil
            return
        }
        let steps = cleaning.prefix { $0.problem == nil }.map(\.step)
        if preview?.name == tag && preview?.steps == steps { return }
        let connection = store.calls
        previewTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled else { return }
            let result: Result<SubscriptionPreviewResult, any Error>
            do {
                result = .success(try await connection.call(Methods.subscriptionPreview, SubscriptionPreview(name: tag, process: steps)))
            } catch {
                result = .failure(error)
            }
            guard !Task.isCancelled, let self else { return }
            switch result {
            case .success(let r):
                preview = CleaningPreview(name: tag, steps: steps, effects: r.process)
                previewError = nil
            case .failure(let error):
                // No content yet to try the steps on: nothing to show, nothing wrong.
                previewError = (error as? RpcError)?.code == ErrorCode.notFound ? nil : KernelStore.message(error)
            }
        }
    }

    public func resetCleaning() {
        if sourceChange == nil && editing == nil { inspectorStale = false }
        cleaningBase = source.map(savedSteps) ?? []
        cleaning = cleaningBase.map(CleaningStep.init)
        cleaningError = nil
        preview = nil
        previewError = nil
    }

    /// Downloads a source again now (`subscription.update`).
    public func updateSource(_ tag: String) {
        guard updating.insert(tag).inserted else { return }
        Task {
            async let shown: Void? = try? Task.sleep(for: ConfigSources.shownFor)
            do {
                let s = try await store.calls.call(Methods.subscriptionUpdate, SubscriptionUpdate(name: tag), timeout: .seconds(60))
                if let i = subscriptions.firstIndex(where: { $0.name == tag }) { subscriptions[i] = s }
            } catch {
                store.actionError = "更新 \(tag) 失败：\(KernelStore.message(error))"
            }
            _ = await shown
            updating.remove(tag)
        }
    }

    /// Writes a change to the sources, where it belongs. `busy` and `failed` are the form's, which
    /// keeps what was typed when it is refused.
    private func write(
        _ ops: [JSONValue], doing: String, removing source: String? = nil, busy: ReferenceWritableKeyPath<NodesModel, Bool>, failed: ReferenceWritableKeyPath<NodesModel, String?>,
        then: @escaping @MainActor (NodesModel) async -> Void
    ) {
        guard let generation, !self[keyPath: busy] else { return }
        self[keyPath: failed] = nil
        if store.isManaged {
            store.requestTakeover(with: ops, base: generation, doing: doing, removing: source) { [weak self] in
                self?[keyPath: failed] = $0
            } then: { [weak self] in
                if let self { await then(self) }
            }
            return
        }
        let patch = EditPatch(target: .write, operations: ops, generation: generation, path: filePath)
        self[keyPath: busy] = true
        Task {
            do {
                try await apply(patch, duration: .hour, note: "")
                await then(self)
            } catch {
                self[keyPath: failed] = KernelStore.message(error)
            }
            self[keyPath: busy] = false
        }
    }

    /// Writes the edited steps into the file (an `upsert` of the source, the rest of the file
    /// as it is).
    public func saveCleaning() {
        guard !savingCleaning, let tag = source, cleaning.allSatisfy({ $0.problem == nil }) else { return }
        guard !inspectorStale, savedSteps(tag) == cleaningBase else {
            cleaningError = "配置已更改，请还原后重新编辑"
            return
        }
        let steps = cleaning.map(\.step)
        guard let next = Cleaning.replacing(steps, of: tag, in: file) else {
            cleaningError = "配置文件里没有 \(tag)"
            return
        }
        write(ConfigPatch.ops(from: file, to: next), doing: "修改订阅「\(tag)」", busy: \.savingCleaning, failed: \.cleaningError) {
            await $0.load()
            $0.resetCleaning()
        }
    }

    // MARK: Node sources

    public func sourceNameTaken(_ tag: String) -> Bool {
        ImportPlan.names(file).contains(tag) || store.summary.components.contains { $0.name == tag }
    }

    /// Whether `tag` is marked among the members of `group`; on a page without one, where it is
    /// the node most goes by, or in use in the group a tap chooses it in.
    package func chosen(_ tag: String, in group: String?) -> Bool {
        guard store.profile == nil else { return false }
        if let group { return store.selected(group) == tag }
        return store.mainRoute.last == tag || store.choice(of: tag).flatMap(store.selected) == tag
    }

    /// Has `group` go by `tag`; one that picks its own says so.
    package func use(_ tag: String, in group: String) {
        guard !store.isManual(group) else { return store.select(group, tag) }
        let kind = store.group(group)?.kind ?? .urltest
        store.window?.said.tell(TextTable.text(.message, "group_picks_\(kind.rawValue)", ["group": group]))
    }

    // MARK: A source's nodes

    /// The source a node comes from, when it is a source's.
    public func source(of tag: String) -> String? {
        store.subscriptionOwner[tag] ?? store.summary.subscriptions.first { tag.hasPrefix($0 + "/") }
    }

    /// Opens the source's cleaning with a new step for this node: dropping it, or renaming
    /// it (the new name to fill in). The kernel previews the effect as it is edited.
    public func cleanNode(_ tag: String, rename: Bool) {
        guard let src = source(of: tag) else { return }
        let name = NodeName.short(tag, source: src)
        let exact = "^" + NSRegularExpression.escapedPattern(for: name) + "$"
        selection = src
        sourceTab = .cleaning
        var step = CleaningStep(kind: rename ? .rename : .exclude)
        if rename {
            step.renames = [CleaningStep.Rename(pattern: exact, replace: name)]
        } else {
            step.pattern = exact
        }
        cleaning.append(step)
    }

    package func loadFailing(of src: String) async {
        guard store.runs else { return }
        let report = try? await store.calls.call(Methods.insightNodes, InsightNodesQuery(days: 7, subscription: src))
        guard !Task.isCancelled else { return }
        failing[src] = report?.suggestions?.first { $0.subscription == src && !$0.nodes.isEmpty }
    }

    /// Opens the source's cleaning with the step that drops those that failed all week.
    package func cleanFailing(of src: String) {
        guard let found = failing[src] else { return }
        selection = src
        sourceTab = .cleaning
        if !cleaning.contains(where: { $0.step == found.step }) { cleaning.append(CleaningStep(found.step)) }
    }

    // MARK: A source's settings

    /// The source as the file has it; nil for one the file does not have.
    public func sourceValue(_ tag: String) -> JSONValue? { Cleaning.source(tag, in: file) }

    /// Writes the source's settings (and a new name, renamed everywhere) into the file.
    public func saveSource(_ tag: String, value: JSONValue) {
        guard !sourceSaving else { return }
        guard !inspectorStale else {
            sourceError = "配置已更改，请还原后重新编辑"
            return
        }
        let saved = FollowedFile.follows(file)
            ? FollowedFile.saveSource(value, original: tag, takenBy: sourceGroups(tag), in: file)
            : SourceEdit.replacing(tag, with: value, in: file)
        guard let ops = saved else {
            sourceError = "配置文件里没有 \(tag)"
            return
        }
        // Whether it is in effect now, and by which name, the kernel says next.
        writeSource(ops, doing: "修改订阅「\(tag)」", selectAfter: ownSource == tag ? nil : Profile.name(value))
    }

    /// Deleting the source from the file; nil in a followed configuration, whose groups the
    /// kernel takes it out of.
    public func sourceRemoval(_ tag: String) -> ComponentRemoval? {
        FollowedFile.follows(file) ? nil : ComponentRemoval(tag, section: "subscriptions", in: file, catalog: catalog)
    }

    /// Removes the source from the file, once the user agreed to what goes with it.
    public func deleteSource(_ tag: String) {
        // From its menu nothing of it is open to say it in.
        let failed: ReferenceWritableKeyPath<NodesModel, String?> = source == tag ? \.sourceError : \.deleteError
        guard sourceValue(tag) != nil else {
            self[keyPath: failed] = "配置文件里没有 \(tag)"
            return
        }
        writeSource(
            sourceRemoval(tag)?.ops ?? FollowedFile.remove(tag, in: file), doing: "删除订阅「\(tag)」", removing: tag, failed: failed, selectAfter: nil)
    }

    private var deleteError: String? {
        get { nil }
        set { if let newValue { store.actionError = "删除失败：\(newValue)" } }
    }

    private func writeSource(
        _ ops: [JSONValue], doing: String, removing source: String? = nil, failed: ReferenceWritableKeyPath<NodesModel, String?> = \.sourceError,
        selectAfter: String?
    ) {
        guard !inspectorStale else { return }
        write(ops, doing: doing, removing: source, busy: \.sourceSaving, failed: failed) {
            $0.resetSource()
            await $0.load()
            $0.selection = selectAfter
        }
    }
}


/// The same destination in the Mac sidebar and iOS navigation stack.
public enum NodeScope: Hashable, Sendable {
    /// `provider` is the one the configuration follows as a whole.
    case group(String), source(String), provider, all
}

public enum ConfigTarget: Hashable, Sendable {
    case members(NodeScope), rules(RulesModel.Tab), endpoint(String)
    /// Where a subscription is changed.
    case sourceSettings(String)
}

extension WindowModel {
    /// Opens what was added here to a followed configuration and has no effect.
    public func open(addition: FollowLeftOut) {
        if addition.kind == .endpoint {
            adding = EndpointEditor(store: store, endpoint: addition.name, leftOut: addition.cause != .groupGone)
            return
        }
        visit(.nodes) { $0.nodes?.openAddition(addition) }
    }

    /// Opens a page on part of the configuration in use, or of `profile`, which is not.
    public func openConfigTarget(_ target: ConfigTarget, of profile: String? = nil) {
        switch target {
        case .members(let scope):
            visit(.nodes, of: profile) { $0.nodes?.initialScope = scope }
        case .rules(let tab):
            visit(.rules, of: profile) { $0.rules?.tab = tab }
        case .endpoint(let name):
            open(endpoint: name)
        case .sourceSettings(let name):
            visit(.nodes, of: profile) {
                $0.nodes?.initialScope = .source(name)
                $0.nodes?.openSettings(name)
            }
        }
    }
}
