import RivuletControl
import RivuletKit
import SwiftUI

/// A source can be present in the running configuration before its first status arrives.
package struct SourceOverview {
    package let tag: String
    package let status: SubscriptionStatus?
    package let count: Int
    package let local: Bool
    /// Whether it is one of the configuration's subscriptions, to clean or to change by itself,
    /// and may be.
    package let editable: Bool
    package let updating: Bool
    private let provides: Bool

    /// The provider the configuration follows as a whole.
    @MainActor package init?(providerOf store: KernelStore) {
        guard let status = store.provider else { return nil }
        (tag, self.status, count, local) = (status.name, status, Int(clamping: status.nodes), false)
        (editable, updating, provides) = (false, store.managedBusy, true)
    }

    @MainActor package init(model: NodesModel, tag: String) {
        self.tag = tag
        (editable, updating, provides) = (model.store.editable(tag), model.updating.contains(tag), false)
        let status = model.status(tag)
        self.status = status
        count = status.map { Int(clamping: $0.nodes) } ?? model.store.members(tag).count
        if let status { local = status.type == .local }
        else { local = Cleaning.source(tag, in: model.effective)?["type"]?.stringValue == "local" }
    }

    @MainActor package func update(_ model: NodesModel) {
        if provides { model.store.updateManaged() } else { model.updateSource(tag) }
    }

    /// Its page, which only a subscription has.
    @MainActor package func open(_ tab: NodesModel.SourceTab, in model: NodesModel) {
        guard !provides else { return }
        model.selection = tag
        model.sourceTab = tab
    }

    package var failed: Bool { status?.failed == true }
    package var directoryCaption: String? {
        if status?.usingCache == true { return caption }
        if !failed, let q = Cleaning.allowance(status?.userinfo) { return L("剩余 %@", q.remaining) }
        return caption
    }

    package var caption: String? {
        if let note = cachedDownload(status?.code, updated: status?.updatedMs, now: Date()) { return note }
        if failed { return L("更新失败") }
        if let updated = status?.currentMs { return L("%@更新", Format.ago(updated, now: Date())) }
        if local { return L("本地文件") }
        return nil
    }
}

/// The ring shows remaining data, never an invented percentage for an unmetered source.
package struct SourceMark: View {
    let fraction: Double?
    let local: Bool
    @Environment(\.accessibilityReduceMotion) private var reducedMotion

    package init(fraction: Double?, local: Bool) {
        self.fraction = fraction
        self.local = local
    }

    package var body: some View {
        ZStack {
            Circle().fill(Theme.raised)
            if let fraction {
                Circle().strokeBorder(Theme.line, lineWidth: 3)
                Circle().inset(by: 1.5).trim(from: 0, to: fraction)
                    .stroke(fraction < 0.1 ? Theme.reject : Theme.accent, style: StrokeStyle(lineWidth: 3, lineCap: .round))
                    .rotationEffect(.degrees(-90))
                    .animation(reducedMotion ? nil : .smooth(duration: 0.35), value: fraction)
            }
            Image(systemName: local ? "doc" : "water.waves")
                .font(.system(size: 21, weight: .medium)).foregroundStyle(Theme.accentText)
        }
        .frame(width: 50, height: 50)
        .accessibilityHidden(true)
    }
}

/// Used quota as a thin bar, the status colour once it is nearly gone.
public struct QuotaBar: View {
    let used: Double

    public init(used: Double) {
        self.used = used
    }

    public var body: some View {
        GeometryReader { geo in
            ZStack(alignment: .leading) {
                Capsule().fill(Theme.fill)
                Capsule().fill(used > 0.9 ? Theme.reject : Theme.accent)
                    .frame(width: max(3, geo.size.width * used))
            }
        }
        .frame(height: 5)
    }
}

#if os(macOS)
/// A cancelled refresh stops scheduling rotations. The current revolution still
/// finishes at the resting angle, including for a very short or failed request.
public struct SourceRefreshLabel: View {
    private let updating: Bool
    private let compact: Bool
    @State private var angle = 0.0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(updating: Bool, compact: Bool = false) {
        self.updating = updating
        self.compact = compact
    }

    public var body: some View {
        HStack(spacing: 5) {
            Image(systemName: "arrow.clockwise")
                .frame(width: 16, height: 16)
                .rotationEffect(.degrees(angle))
                .foregroundStyle(updating ? Theme.accentText : Theme.t2)
                .animation(.easeOut(duration: 0.15), value: updating)
                .task(id: updating && !reduceMotion) {
                    guard updating && !reduceMotion else { return }
                    while !Task.isCancelled {
                        withAnimation(.linear(duration: 0.85)) { angle += 360 }
                        do { try await Task.sleep(for: .milliseconds(850)) } catch { return }
                    }
                }
            if !compact { Text(L("更新")) }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(updating ? L("正在更新订阅") : L("更新订阅"))
    }
}
#endif

/// A node source in the inspector: its nodes, and its cleaning steps with what each did.
public struct SourceInspector: View {
    @Bindable var model: NodesModel
    let tag: String
    @State private var discarding = false
    @State private var nextTab: NodesModel.SourceTab?

    public init(model: NodesModel, tag: String) {
        self.model = model
        self.tag = tag
    }

    public var body: some View {
        let s = model.status(tag)
        // Not in effect: nothing of it to update or to show the nodes of.
        let own = model.ownSource == tag
        // Of the other device's, in a followed configuration, only the nodes are shown.
        let editable = own || model.store.editable(tag)
        VStack(spacing: 0) {
            VStack(spacing: 0) {
                HStack(alignment: .firstTextBaseline) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(tag).font(.editorName)
                            .lineLimit(1).truncationMode(.middle).help(tag)
                        if let url = Cleaning.source(tag, in: own ? model.file : model.effective)?["url"]?.stringValue {
                            Text(Ownership.host(url)).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        }
                    }
                    Spacer()
                    #if os(macOS)
                    if s?.type != .local && !own {
                        Button { model.updateSource(tag) } label: {
                            SourceRefreshLabel(updating: model.updating.contains(tag))
                        }
                        .fixedSize()
                        .disabled(!model.store.status.isOpen)
                    }
                    #else
                    if model.updating.contains(tag) {
                        ProgressView().controlSize(.small)
                    } else if !own {
                        Button(L("更新")) { model.updateSource(tag) }
                            .disabled(s?.type == .local)
                    }
                    #endif
                    // A phone's navigation bar has the way back.
                    #if os(macOS)
                    Button {
                        if model.inspectorDirty {
                            nextTab = nil
                            discarding = true
                        } else { model.selection = nil }
                    } label: {
                        Image(systemName: "xmark.circle.fill").font(.system(size: 17)).foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)
                    .keyboardShortcut(.cancelAction)
                    .help(L("关闭（Esc）"))
                    #endif
                }
                .padding(.horizontal, 16).padding(.top, 14).padding(.bottom, 10)
                if editable && !own {
                    Picker("", selection: Binding(
                        get: { model.sourceTab },
                        set: { tab in
                            guard tab != model.sourceTab else { return }
                            if model.inspectorDirty {
                                nextTab = tab
                                discarding = true
                            } else { model.sourceTab = tab }
                        }
                    )) {
                        ForEach(NodesModel.SourceTab.allCases, id: \.self) { Text($0.title).tag($0) }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .padding(.horizontal, 16).padding(.bottom, 14)
                }
            }
            .inspectorEdge(.top)
            switch own ? .settings : editable ? model.sourceTab : .nodes {
            case .nodes: SourceNodes(model: model, tag: tag, status: s)
            case .cleaning: CleaningEditor(model: model, tag: tag)
            case .settings: SourceSettings(model: model, tag: tag)
            }
        }
        #if os(macOS)
        .scrollContentBackground(.hidden)
        #endif
        .disabled(model.inspectorBusy)
        .confirmationDialog(L("放弃未保存的订阅更改？"), isPresented: $discarding, titleVisibility: .visible) {
            Button(L("放弃更改"), role: .destructive) {
                model.resetSource()
                model.resetCleaning()
                if let nextTab { model.sourceTab = nextTab }
                else { model.selection = nil }
            }
            Button(L("继续编辑"), role: .cancel) {}
        }
    }
}

/// A source's own settings: its name, where it comes from, how often it is checked, which
/// way it is downloaded, and the User-Agent; saving writes the file (a new name is renamed
/// wherever the file uses it). Removing it says first what uses it.
public struct SourceSettings: View {
    let model: NodesModel
    let tag: String
    private var draft: [String: JSONValue] {
        get { model.sourceDraft(tag) }
        nonmutating set { model.changeSource(tag, to: newValue) }
    }
    @State private var deleting = false

    static let intervals: [(String, String)] = [("6h", L("6 小时")), ("12h", L("12 小时")), ("1d", L("1 天")), ("3d", L("3 天")), ("7d", L("7 天"))]

    public var body: some View {
        let original = model.sourceValue(tag)?.objectValue ?? [:]
        let remote = (draft["type"] ?? original["type"])?.stringValue == "remote"
        VStack(spacing: 0) {
            WorkspaceForm {
                if model.inspectorStale {
                    Label(L("来源已更改，请还原后重新编辑"), systemImage: "exclamationmark.triangle")
                } else if original.isEmpty {
                    Text(L("这个来源跟着订阅更新。请先在配置页改成自定义。")).foregroundStyle(.secondary)
                } else {
                    Section {
                        field(L("名字"), key: "name")
                        if model.store.catalog.supportsUngroupedSource(remote: remote) {
                            Toggle(L("创建同名组"), isOn: Binding(
                                get: { draft["create_group"] != .bool(false) },
                                set: { draft["create_group"] = $0 ? nil : .bool(false) }
                            ))
                        }
                        if remote {
                            VStack(alignment: .leading, spacing: 8) {
                                Text(L("订阅地址"))
                                TextField(L("订阅地址"), text: text("url"), prompt: Text("https://"), axis: .vertical)
                                    .labelsHidden().textFieldStyle(.roundedBorder).lineLimit(1...5)
                                    #if os(iOS)
                                    .keyboardType(.URL).textInputAutocapitalization(.never)
                                    #endif
                                    .autocorrectionDisabled()
                                if let problem = WebAddress.problem(draft["url"]?.stringValue ?? "") { ErrorLine(text: problem) }
                            }
                            Picker(L("多久检查一次"), selection: text("update_interval")) {
                                // What the provider asks for, which shows while it is in use.
                                let given = original["update_interval"] == nil ? model.status(tag)?.updateIntervalMs : nil
                                Text([L("默认"), given.map(Format.interval)].compactMap { $0 }.joined(separator: " · ")).tag("")
                                ForEach(Self.intervals, id: \.0) { Text($0.1).tag($0.0) }
                                let v = draft["update_interval"]?.stringValue ?? ""
                                if !v.isEmpty, !Self.intervals.contains(where: { $0.0 == v }) { Text(v).tag(v) }
                            }
                            Picker(L("下载出口"), selection: text("download_detour")) {
                                Text(L("按规则")).tag("")
                                ForEach(model.referable(except: tag).filter { $0 != "block" }, id: \.self) { Text(Labels.outbound($0)).tag($0) }
                            }
                            field("User-Agent", key: "user_agent", prompt: L("默认（兼容 mihomo）"))
                        } else {
                            field(L("文件"), key: "path")
                        }
                    }
                    let takenBy = model.sourceGroups(tag)
                    if !takenBy.isEmpty {
                        // And any the followed device has no more, to take it out of.
                        let groups = model.groupTags.filter { takenBy[$0] != nil } + takenBy.keys.filter { !model.groupTags.contains($0) }.sorted()
                        Section(header: EditorHeading(L("在这些组里"))) {
                            ForEach(groups, id: \.self) { g in
                                Toggle(g, isOn: Binding(
                                    get: { model.sourceGroups(tag)[g] ?? false },
                                    set: { model.changeSource(tag, groups: model.sourceGroups(tag).merging([g: $0]) { _, new in new }) }))
                                .help(g)
                            }
                        }
                    }
                    Section {
                        Button(L("删除这个来源…"), role: .destructive) { deleting = true }
                            .confirmationDialog(L("删除来源「%@」？", tag), isPresented: $deleting, titleVisibility: .visible) {
                                if model.deleteProblem(tag).isEmpty {
                                    Button(L("删除"), role: .destructive) { model.deleteSource(tag) }
                                }
                                Button(L("取消"), role: .cancel) {}
                            } message: {
                                Text(model.deleteMessage(tag))
                            }
                    }
                }
            }
            if changed || model.sourceError != nil {
                HStack(spacing: 8) {
                    if let e = model.sourceError {
                        Label(e, systemImage: "xmark.octagon.fill").foregroundStyle(Theme.danger).lineLimit(2)
                    } else if taken {
                        Label(L("名称已被使用"), systemImage: "exclamationmark.circle").foregroundStyle(.secondary)
                    }
                    Spacer(minLength: 8)
                    if model.sourceSaving { ProgressView().controlSize(.small) }
                    Button(L("还原")) { model.resetSource() }
                    Button(L("保存")) { save() }
                        .buttonStyle(.borderedProminent)
                        .disabled(!changed || !valid || model.sourceSaving || model.inspectorStale)
                }
                .font(.editorBar)
                .padding(.horizontal, 16).padding(.vertical, 10)
                .inspectorEdge(.bottom)
            }
        }
    }

    /// A phone's form drops a field's own label.
    @ViewBuilder
    private func field(_ label: String, key: String, prompt: String? = nil) -> some View {
        #if os(iOS)
        LabeledContent(label) {
            TextField(label, text: text(key), prompt: prompt.map { Text($0) })
                .multilineTextAlignment(.trailing).textInputAutocapitalization(.never).autocorrectionDisabled()
        }
        #else
        TextField(label, text: text(key), prompt: prompt.map { Text($0) })
        #endif
    }

    private func text(_ key: String, default value: String = "") -> Binding<String> {
        Binding(
            get: { draft[key]?.stringValue ?? value },
            set: { draft[key] = $0.isEmpty ? nil : .string($0) })
    }

    private func save() {
        var value = draft.filter { $0.value != .string("") }
        if let address = value["url"]?.stringValue.flatMap(WebAddress.complete) { value["url"] = .string(address) }
        model.saveSource(tag, value: .object(value))
    }

    private var changed: Bool { model.inspectorStale || model.inspectorDirty }

    private var taken: Bool {
        let name = draft["name"]?.stringValue ?? ""
        return name != tag && model.sourceNameTaken(name)
    }

    private var valid: Bool {
        let name = draft["name"]?.stringValue ?? ""
        guard !name.isEmpty, !name.contains("/"), !taken else { return false }
        if draft["type"]?.stringValue == "remote" { return ImportModel.address(draft["url"]?.stringValue ?? "") != nil }
        return !(draft["path"]?.stringValue ?? "").isEmpty
    }
}

/// The source's state and its nodes, each with its latency; clicking one selects it in
/// the source's group.
public struct SourceNodes: View {
    let model: NodesModel
    let tag: String
    let status: SubscriptionStatus?

    public var body: some View {
        let store = model.store
        let members = store.members(tag)
        // Only the configuration in use has something chosen.
        let current = store.profile == nil ? store.selected(tag) : nil
        WorkspaceForm {
            Section {
                LabeledContent(TextTable.text(.objectKind, "node"), value: "\(status?.nodes ?? UInt(members.count))")
                if let note = cachedDownload(status?.code, updated: status?.updatedMs, now: Date()) {
                    Text(note).foregroundStyle(Theme.t3)
                } else if let u = status?.currentMs {
                    LabeledContent(L("更新于"), value: Format.ago(u, now: Date()))
                }
                if let n = status?.nextUpdateMs {
                    LabeledContent(L("下次"), value: Format.until(n, now: Date()))
                }
                if let every = status?.updateIntervalMs {
                    LabeledContent(L("多久检查一次"), value: Format.interval(every))
                }
                if let s = status, s.failed {
                    LabeledContent(L("上次更新")) {
                        Label(RuleSetText.failure(s, category: s.category), systemImage: "exclamationmark.triangle.fill")
                            .foregroundStyle(Theme.reject)
                            .help(RuleSetText.failureHelp(s, category: s.category) ?? "")
                    }
                }
                if let q = Cleaning.quota(status?.userinfo) {
                    LabeledContent(TextTable.text(.event, "traffic")) {
                        VStack(alignment: .trailing, spacing: 4) {
                            Text(q.line).monospacedDigit()
                            QuotaBar(used: q.used).frame(width: 120)
                        }
                    }
                }
                ForEach(status?.skipped ?? [], id: \.reason) { k in
                    LabeledContent(L("跳过 · %@", k.reasonText), value: "\(k.count)")
                        .help(k.example)
                }
            }
            Section {
                ForEach(members, id: \.self) { m in
                    HStack(spacing: 8) {
                        if current != nil { Image(systemName: "checkmark").opacity(m == current ? 1 : 0).foregroundStyle(Color.accentColor) }
                        Text(m.hasPrefix(tag + "/") ? String(m.dropFirst(tag.count + 1)) : m).lineLimit(1)
                        Spacer()
                        if store.runs { MemberLatency(store: store, tag: m) }
                    }
                    .contentShape(Rectangle())
                    .onTapGesture { if current != nil { model.use(m, in: tag) } }
                }
            } header: {
                HStack {
                    Text(TextTable.text(.objectKind, "node"))
                    Spacer()
                    if store.runs {
                        Button(TextTable.text(.word, "group_switch_reason.probe")) {
                            if !members.isEmpty { store.test(store.isManual(tag) ? [tag] : members) }
                        }
                        .buttonStyle(.borderless)
                        .disabled(!store.status.isOpen || members.isEmpty)
                    }
                }
            }
        }
    }
}

/// The source's `process` steps, in order, each with what it did to the last content:
/// how many it removed, which names it changed; edited steps show the kernel's preview as
/// they change. Steps can be edited, added, moved and removed, then written into the file.
public struct CleaningEditor: View {
    @Bindable var model: NodesModel
    let tag: String

    public var body: some View {
        let effects = model.effects(tag)
        ScrollViewReader { reader in
            WorkspaceForm {
                if model.cleaning.isEmpty {
                    Section {
                        Text(L("无")).foregroundStyle(.secondary)
                    }
                }
                ForEach(Array(model.cleaning.enumerated()), id: \.offset) { i, step in
                    CleaningStepSection(
                        step: $model.cleaning.row(step), index: i, count: model.cleaning.count, effect: effects[safe: i] ?? nil,
                        move: { model.cleaning.swapAt(i, $0) }, remove: { model.cleaning.remove(at: i) })
                }
                Section {
                    HStack(spacing: 10) {
                        Menu {
                            ForEach(CleaningStep.Kind.allCases, id: \.self) { k in
                                Button(k.title) { model.cleaning.append(CleaningStep(kind: k)) }
                            }
                        } label: {
                            Label(L("添加"), systemImage: "plus")
                        }
                        .menuIndicator(.hidden).fixedSize()
                        Spacer(minLength: 0)
                        if model.savingCleaning { ProgressView().controlSize(.small) }
                        Button(L("还原")) { model.resetCleaning() }
                            .fixedSize().disabled(!model.cleaningEdited || model.savingCleaning)
                        Button(L("写进配置文件")) { model.saveCleaning() }
                        .buttonStyle(.borderedProminent).fixedSize()
                        .disabled(!model.cleaningEdited || model.savingCleaning || !model.fromFile
                            || model.cleaning.contains { $0.problem != nil })
                    }
                    if let e = model.cleaningError ?? model.previewError {
                        ErrorLine(text: e)
                    }
                }
                .id("actions")
            }
            // A step added, here or by what opened this, is the last one.
            .task(id: model.cleaning.count) {
                if model.cleaningEdited { reader.scrollTo("actions", anchor: .bottom) }
            }
        }
    }
}

/// One step: its kind, its fields, what it did, and moving or removing it.
public struct CleaningStepSection: View {
    @Binding var step: CleaningStep
    let index: Int
    let count: Int
    let effect: ProcessEffect?
    let move: (Int) -> Void
    let remove: () -> Void
    @State private var showNames = false

    public var body: some View {
        Section {
            HStack(spacing: 8) {
                NumberBadge(number: index + 1, tint: nil)
                Picker("", selection: Binding(get: { step.kind }, set: { k in if k != step.kind { step = CleaningStep(kind: k) } })) {
                    ForEach(CleaningStep.Kind.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .labelsHidden()
                .fixedSize()
                Spacer()
                if let effect {
                    Text(Cleaning.effect(effect)).monospacedDigit().foregroundStyle(.secondary)
                } else if let p = step.problem {
                    Text(p).foregroundStyle(Theme.reject)
                }
                Menu {
                    Button(L("上移")) { move(index - 1) }.disabled(index == 0)
                    Button(L("下移")) { move(index + 1) }.disabled(index == count - 1)
                    Divider()
                    Button(L("删除"), role: .destructive, action: remove)
                } label: {
                    Image(systemName: "ellipsis.circle")
                }
                #if os(macOS)
                .menuStyle(.borderlessButton)
                #endif
                .menuIndicator(.hidden)
                .fixedSize()
            }
            switch step.kind {
            case .include, .exclude:
                TextField(L("正则"), text: $step.pattern, prompt: Text(L("港|HK")))
                    .font(.body.monospaced())
            case .rename:
                ForEach(step.renames) { r in
                    let row = $step.renames.row(r)
                    HStack(spacing: 6) {
                        TextField(L("正则"), text: row.pattern, prompt: Text(L("^🇭🇰 香港")))
                        Image(systemName: "arrow.right").foregroundStyle(.secondary)
                        TextField(L("替换"), text: row.replace, prompt: Text("HK"))
                        Button {
                            step.renames.removeAll { $0.id == r.id }
                        } label: {
                            Image(systemName: "minus.circle")
                        }
                        .buttonStyle(.borderless)
                        .disabled(step.renames.count == 1)
                    }
                    .font(.body.monospaced())
                    .labelsHidden()
                }
                Button {
                    step.renames.append(.init())
                } label: {
                    Label(L("替换"), systemImage: "plus")
                }
                .buttonStyle(.borderless)
                if let effect, !Cleaning.renamed(effect).isEmpty {
                    RowDisclosure(L("改名前后"), isExpanded: $showNames) {
                        Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 8, verticalSpacing: 4) {
                            ForEach(Array(Cleaning.renamed(effect).enumerated()), id: \.offset) { _, c in
                                GridRow {
                                    Text(c.before).foregroundStyle(.secondary)
                                    Image(systemName: "arrow.right").font(.caption).foregroundStyle(.tertiary)
                                    Text(c.after)
                                }
                            }
                        }
                        .font(.callout)
                        .textSelection(.enabled)
                    }
                }
            case .sort:
                Picker(L("顺序"), selection: $step.order) {
                    Text(L("名字")).tag(RivuletControl.SortOrder.name)
                    Text(L("原顺序")).tag(RivuletControl.SortOrder.original)
                }
                .pickerStyle(.segmented)
            case .dedupe:
                EmptyView()
            }
        }
    }
}

/// A member's latency in a list, a view of its own so a result redraws only its row.
struct MemberLatency: View {
    let store: KernelStore
    let tag: String

    var body: some View {
        LatencyLabel(
            result: store.measured(tag), testing: store.isTesting(tag),
            onTest: store.status.isOpen ? { store.test([tag]) } : nil, compact: true)
    }
}
