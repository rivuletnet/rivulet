import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// What the nodes page has pushed over its list.
private enum NodesStep: Hashable {
    case scope(NodeScope)
    /// The shared editors: the node, group or source open in the model.
    case detail
}

/// The nodes page: every node, the groups with the node each has chosen, and the
/// subscriptions with what is left of them; each opens its members as tiles. A node and a
/// group open the shared editors, a subscription its nodes, cleaning and settings.
struct NodesView: View {
    let app: AppModel
    @State private var deleting: String?
    @State private var scopes: [NodeScope] = Screenshot.nodesScope.map { [$0] } ?? []
    /// The edit as it was opened: a new node is unsaved from the start, but has nothing to
    /// lose until it differs from this. Here it lasts while another tab shows, as the edit does.
    @State private var opened: ComponentEditing?
    /// Those of the configuration in use; of another one they are over its page (``MoreView``).
    private var nodes: NodesModel? { app.window.keptNodes }

    var body: some View {
        NavigationStack(path: path) {
            Group {
                if let model = nodes {
                    NodesRoot(model: model, opened: opened, addNodes: app.beginAdding) { deleting = $0 }
                } else {
                    // The model exists while this tab is shown; a moment at most.
                    ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity).workspacePage()
                }
            }
            .navigationTitle(TextTable.text(.objectKind, "node"))
            .onChange(of: nodes?.initialScope, initial: true) { _, scope in
                if let scope {
                    scopes = [scope]
                    nodes?.initialScope = nil
                }
            }
            // A page of a group or source that is gone goes with it.
            .onChange(of: app.store.nodeScopes) { _, known in
                if app.store.status.isOpen { scopes.removeAll { !known.contains($0) } }
            }
        }
        // Built with its model: the stack of another one would hold an unsaved editor's page as
        // it was without one, blank.
        .id(nodes.map(ObjectIdentifier.init))
        // On the stack: a dialog of the list does not show over the pages it pushed.
        .modifier(NodeEditing(model: nodes, opened: $opened, deleting: $deleting))
    }

    /// The scopes opened, and over them the editor while the model has something open: one
    /// stack, so an editor closes to the page it was opened from.
    private var path: Binding<[NodesStep]> {
        let open = nodes?.inspecting == true
        return Binding(
            get: { scopes.map(NodesStep.scope) + (open ? [.detail] : []) },
            set: { steps in
                scopes = steps.compactMap { if case .scope(let s) = $0 { s } else { nil } }
                if open && !steps.contains(.detail) { nodes?.closeInspector() }
            })
    }
}

/// What the pages of nodes share, on the stack they are in: the edit as it was opened, and
/// before a component is deleted what that does, or what stops it.
struct NodeEditing: ViewModifier {
    let model: NodesModel?
    @Binding var opened: ComponentEditing?
    @Binding var deleting: String?

    func body(content: Content) -> some View {
        content
            .onChange(of: model.map(ObjectIdentifier.init), initial: true) {
                // Saving ends an editor of its own here; it is not opened again on what it saved.
                model?.reopenAfterSave = false
            }
            .onChange(of: model?.editing?.id, initial: true) {
                if let edit = model?.editing, edit.id != opened?.id { opened = edit }
            }
            .alert(
                phoneText("Delete “\(deleting ?? "")”?"), isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
                presenting: deleting
            ) { tag in
                if let model, model.deleteProblem(tag).isEmpty {
                    if model.isSource(tag) {
                        Button(phoneText("Delete"), role: .destructive) { model.deleteSource(tag) }
                    } else if model.canWriteDelete(tag) {
                        Button(phoneText("Delete from configuration file"), role: .destructive) { model.delete(tag, mode: .write) }
                    }
                    if model.store.runs, !model.withoutEffect(tag), !model.isSource(tag) {
                        Button(phoneText("Remove for 1 hour")) { model.delete(tag, mode: .temporary) }
                    }
                } else {
                    Button(phoneText("OK")) {}
                }
                Button(phoneText("Cancel"), role: .cancel) {}
            } message: { tag in
                Text(model?.deleteMessage(tag) ?? "")
            }
    }
}

private extension KernelStore {
    var nodeScopes: Set<NodeScope> {
        Set([.all] + (managed == nil ? [] : [.provider]) + allGroups.map(NodeScope.group) + summary.subscriptions.map(NodeScope.source))
    }
}

extension NodesModel {
    /// A node, a group or a source is open.
    var inspecting: Bool { editing != nil || source != nil }

    func closeInspector() {
        editing = nil
        selection = nil
    }
}

private struct NodesRoot: View {
    @Bindable var model: NodesModel
    let opened: ComponentEditing?
    let addNodes: () -> Void
    let delete: (String) -> Void

    var body: some View {
        let store = model.store
        let sources = store.summary.subscriptions
        // A node source's own group is the source's entry.
        let groups = store.allGroups.filter { !sources.contains($0) }
        let total = store.nodeInventory.all.count
        let provider = SourceOverview(providerOf: store)
        let empty = groups.isEmpty && sources.isEmpty && provider == nil && total == 0
        List {
            if !empty {
                Section {
                    NavigationLink(value: NodesStep.scope(.all)) {
                        HStack(spacing: 10) {
                            Image(systemName: "square.grid.2x2").foregroundStyle(Theme.t2).accessibilityHidden(true)
                            Text(phoneText("All nodes")).foregroundStyle(Theme.t1)
                            Spacer(minLength: 8)
                            Text("\(total)").monospacedDigit().foregroundStyle(Theme.t3)
                        }
                    }
                }
                .listRowBackground(WorkspaceRow())
            }
            if !groups.isEmpty {
                Section(phoneText("Groups")) {
                    ForEach(groups, id: \.self) { g in
                        let chosen = store.selected(g)
                        NavigationLink(value: NodesStep.scope(.group(g))) {
                            DirectoryRow(
                                title: g,
                                detail: chosen == nil && !store.runs ? store.typeLabel(g) ?? "—" : selection(chosen, udp: store.udpMember(g), sources: sources),
                                count: store.members(g).count,
                                latency: !store.runs ? nil : chosen.flatMap { store.role($0) == .block ? nil : store.latency($0) })
                        }
                        .contextMenu {
                            if !store.followed { Button(phoneText("Edit group…"), systemImage: "slider.horizontal.3") { model.selection = g } }
                            if store.runs {
                                Button(TextTable.text(.word, "group_switch_reason.probe"), systemImage: "speedometer") { store.test([g]) }
                                    .disabled(!store.status.isOpen)
                            }
                        }
                    }
                }
                .listRowBackground(WorkspaceRow())
            }
            if !sources.isEmpty || provider != nil {
                Section(phoneText("Subscription sources")) {
                    if let provider { row(.provider, provider) }
                    ForEach(sources, id: \.self) { row(.source($0), SourceOverview(model: model, tag: $0)) }
                }
                .listRowBackground(WorkspaceRow())
            }
        }
        .listStyle(.insetGrouped)
        .workspacePage()
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Menu(phoneText("Add"), systemImage: "plus") {
                    AddNodeButton(model: model, scope: .all)
                    if !store.followed { Button { model.beginNewGroup() } label: { Label(menu: phoneText("New group"), .group) } }
                    Button(action: addNodes) { Label(menu: phoneText("Add subscription"), .subscription) }
                }
                .disabled(store.catalog.isEmpty)
            }
        }
        .overlay {
            if empty, !store.configurationRead {
                LateProgress()
            } else if empty {
                ContentUnavailableView(phoneText("No nodes"), object: .node)
            }
        }
        .navigationDestination(for: NodesStep.self) { step in
            switch step {
            case .scope(let scope): MemberPage(model: model, scope: scope, delete: delete)
            case .detail: NodeDetail(model: model, opened: opened, delete: delete)
            }
        }
    }

    private func row(_ scope: NodeScope, _ source: SourceOverview) -> some View {
        NavigationLink(value: NodesStep.scope(scope)) {
            DirectoryRow(title: source.tag, detail: source.directoryCaption, count: source.count, warn: source.failed)
        }
        .contextMenu { SourceActions(model: model, source: source, delete: delete) }
    }

    private func selection(_ tag: String?, udp: String?, sources: [String]) -> String {
        guard let tag else { return "—" }
        let name = NodeName.short(tag, sources: sources)
        guard let udp else { return name }
        return name + " · UDP " + NodeName.short(udp, sources: sources)
    }
}

/// A group with the node it has chosen, or a source with what is left of it.
private struct DirectoryRow: View {
    let title: String
    let detail: String?
    let count: Int
    var warn = false
    var latency: LatencyResult?
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let large = typeSize.isAccessibilitySize
        VStack(alignment: .leading, spacing: 3) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(title).foregroundStyle(Theme.t1).truncationMode(.middle)
                if warn {
                    Image(systemName: "exclamationmark.triangle.fill").font(.caption).foregroundStyle(Theme.reject)
                        .accessibilityLabel(phoneText("Update failed"))
                }
                Spacer(minLength: 8)
                Text("\(count)").font(.subheadline.monospacedDigit()).foregroundStyle(Theme.t3).fixedSize()
            }
            if let detail {
                let layout = large ? AnyLayout(VStackLayout(alignment: .leading, spacing: 3))
                    : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 8))
                layout {
                    Text(detail).font(.subheadline).foregroundStyle(Theme.t3).truncationMode(.middle)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if let latency { NodeLatency(result: latency).layoutPriority(1) }
                }
            }
        }
        .lineLimit(large ? 2 : 1).padding(.vertical, 2)
        .accessibilityElement(children: .combine)
    }
}

private struct SourceActions: View {
    let model: NodesModel
    let source: SourceOverview
    let delete: (String) -> Void

    var body: some View {
        if !source.local {
            if model.store.runs {
                Button(phoneText("Update"), systemImage: "arrow.clockwise") { source.update(model) }
                    .disabled(source.updating || !model.store.status.isOpen)
            }
        }
        if source.editable {
            Button(phoneText("Clean up…"), systemImage: "line.3.horizontal.decrease") { source.open(.cleaning, in: model) }
            Button(phoneText("Edit subscription…"), systemImage: "slider.horizontal.3") { source.open(.settings, in: model) }
            Button(phoneText("Delete this source…"), systemImage: "trash", role: .destructive) { delete(source.tag) }
        }
    }
}

private struct AddNodeButton: View {
    let model: NodesModel
    let scope: NodeScope

    var body: some View {
        Menu {
            ForEach(model.nodeTypes, id: \.type) { t in
                Button(t.title) { model.beginNewNode(type: t.type, in: scope) }
            }
        } label: {
            Label(menu: phoneText("Add node"), .node)
        }
        .disabled(model.nodeTypes.isEmpty)
    }
}

/// What a group, a source or 全部节点 holds, as tiles; a tap switches to the node, what else
/// there is to do with it is in its menu.
struct MemberPage: View {
    let model: NodesModel
    let scope: NodeScope
    let delete: (String) -> Void
    @State private var search = ""
    @State private var order = NodeMarks.Order.config
    @State private var origin = NodeDirectory.Origin.any
    @AppStorage(NodePresentation.preference) private var details = true
    @ScaledMetric(relativeTo: .subheadline) private var tile: CGFloat = 158

    var body: some View {
        let store = model.store
        let (title, members, group) = contents
        let query = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let origins = scope == .all && !store.summary.subscriptions.isEmpty
        let byOrigin = origins && origin != .any
        let shown = store.arrange(byOrigin ? store.nodeInventory.members(from: origin) : members, search: query, order: order)
        let filtered = !query.isEmpty || byOrigin
        let udp = group.flatMap(store.udpMember)
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                switch scope {
                case .source(let tag): SourceHeader(model: model, source: SourceOverview(model: model, tag: tag))
                case .provider: if let source = SourceOverview(providerOf: store) { SourceHeader(model: model, source: source) }
                case .group(let tag):
                    Text(caption(tag, count: filtered ? "\(shown.count) / \(members.count)" : "\(members.count)"))
                        .font(.subheadline.monospacedDigit()).foregroundStyle(Theme.t3)
                case .all:
                    if origins {
                        TextTabs(options: NodeDirectory.Origin.allCases, selection: $origin) { origin in
                            switch origin {
                            case .any: phoneText("All origins")
                            case .local: phoneText("Local nodes")
                            case .subscriptions: phoneText("Subscription nodes")
                            }
                        } count: {
                            store.nodeInventory.members(from: $0).count
                        }
                    }
                }
                LazyVGrid(columns: [GridItem(.adaptive(minimum: tile), spacing: 9)], spacing: 9) {
                    ForEach(shown, id: \.self) { tag in
                        NodeTile(model: model, tag: tag, scope: scope, group: group, chosen: model.chosen(tag, in: group), udp: tag == udp,
                                 split: udp != nil, details: details, delete: delete)
                            .contextMenu { NodeActions(model: model, tag: tag, scope: scope, delete: delete) }
                    }
                }
            }
            .padding(.horizontal, 16).padding(.vertical, 8)
        }
        .background { WorkspaceBackground(style: .directory).ignoresSafeArea() }
        .overlay {
            if members.isEmpty, !store.configurationRead {
                LateProgress()
            } else if members.isEmpty {
                ContentUnavailableView(phoneText("No members"), object: .node)
            } else if shown.isEmpty {
                ContentUnavailableView {
                    Label(phoneText("No matching nodes"), systemImage: "magnifyingglass")
                } actions: {
                    Button(phoneText("Clear filters")) { search = ""; origin = .any }
                }
            }
        }
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .unusedProfile(store)
        .pageSearch($search, prompt: phoneText("Search nodes"), pushed: true)
        .toolbar {
            if store.runs { ToolbarItem(placement: .primaryAction) {
                let targets = NodeDirectory.probeTargets(group: group, shown: shown, filtered: filtered)
                Button(filtered ? phoneText("Test (\(targets?.count ?? 0))") : TextTable.text(.word, "group_switch_reason.probe"), systemImage: "speedometer") {
                    if let targets { store.test(targets) }
                }
                .disabled(!store.status.isOpen || targets == nil)
            } }
            ToolbarItem(placement: .primaryAction) {
                Menu(phoneText("More"), systemImage: "ellipsis") {
                    switch scope {
                    case .source(let tag): SourceActions(model: model, source: SourceOverview(model: model, tag: tag), delete: delete)
                    case .provider: if let source = SourceOverview(providerOf: store) { SourceActions(model: model, source: source, delete: delete) }
                    case .group(let tag):
                        AddNodeButton(model: model, scope: scope)
                        if !store.followed { Button(phoneText("Edit group…"), systemImage: "slider.horizontal.3") { model.selection = tag } }
                    case .all: AddNodeButton(model: model, scope: scope)
                    }
                    Divider()
                    Toggle(phoneText("Show protocols"), isOn: $details)
                    Picker(phoneText("Sort"), systemImage: "arrow.up.arrow.down", selection: $order) {
                        ForEach(NodeMarks.Order.allCases.filter { store.runs || $0 != .latency }, id: \.self) { Text($0.label).tag($0) }
                    }
                    .pickerStyle(.menu)
                }
            }
        }
    }

    /// Title, member tags, and the group a tap switches in.
    private var contents: (String, [String], String?) {
        let store = model.store
        switch scope {
        case .group(let g): return (g, store.members(g), g)
        case .source(let t): return (t, store.members(t), store.selected(t) != nil ? t : nil)
        case .provider: return (store.provider?.name ?? "", store.providerNodes, nil)
        case .all: return (phoneText("All nodes"), store.nodeInventory.all, nil)
        }
    }

    private func caption(_ group: String, count: String) -> String {
        let store = model.store
        let parts = [phoneText("\(store.typeLabel(group) ?? TextTable.text(.objectKind, "group")) · \(count)"), store.autoState(group, now: Date())]
        return parts.compactMap { $0 }.joined(separator: " · ")
    }
}

/// What is left of a source and when it was last read, over its nodes.
private struct SourceHeader: View {
    let model: NodesModel
    let source: SourceOverview

    var body: some View {
        let quota = Cleaning.allowance(source.status?.userinfo)
        let expiry = Cleaning.expiry(source.status?.userinfo)
        HStack(spacing: 14) {
            SourceMark(fraction: quota?.fraction, local: source.local)
            VStack(alignment: .leading, spacing: 3) {
                if let quota {
                    Text.run(Text(phoneText("Remaining: ")).foregroundStyle(Theme.t3), Text(quota.remaining).fontWeight(.medium), Text(" / " + quota.total).foregroundStyle(Theme.t3))
                }
                let notes = [expiry.map { phoneText("Expires \($0)") }, source.failed ? nil : source.caption].compactMap { $0 }
                if !notes.isEmpty { Text(notes.joined(separator: " · ")).font(.footnote).foregroundStyle(Theme.t3) }
                if source.failed, let status = source.status {
                    Button { source.open(.nodes, in: model) } label: {
                        Label(RuleSetText.failure(status, category: status.category), systemImage: "exclamationmark.triangle.fill")
                            .font(.footnote).foregroundStyle(Theme.reject)
                    }
                }
            }
            .font(.subheadline.monospacedDigit()).foregroundStyle(Theme.t1)
            Spacer(minLength: 0)
            if !source.local, model.store.runs {
                Button { source.update(model) } label: {
                    if source.updating { ProgressView() }
                    else { Label(phoneText("Update subscription"), systemImage: "arrow.clockwise").labelStyle(.iconOnly) }
                }
                .buttonStyle(.glass).buttonBorderShape(.circle)
                .disabled(!model.store.status.isOpen || source.updating)
            }
        }
    }
}

/// The page a node, a group or a source opens: the shared editors.
struct NodeDetail: View {
    @Bindable var model: NodesModel
    let opened: ComponentEditing?
    let delete: (String) -> Void

    var body: some View {
        if let edit = model.editing, model.catalog.role(edit.type) == .group {
            // A group's editor has its own bar, and asks by itself.
            GroupEditor(model: model, edit: edit, opened: opened, delete: delete).id(edit.id)
                .navigationBarTitleDisplayMode(.inline)
                .unusedProfile(model.store)
                .workspacePage()
        } else {
            editor
        }
    }

    private var editor: some View {
        Group {
            if let tag = model.source {
                SourceInspector(model: model, tag: tag)
                    .navigationTitle(TextTable.text(.objectKind, "subscription"))
            } else {
                ComponentEditor(model: model, delete: delete)
                    // For screenshots of the save buttons (`-editorScroll bottom`).
                    .environment(\.editorStartsAtBottom, Screenshot.atBottom("editor"))
                    .navigationTitle(model.editing?.original == nil ? phoneText("Add node") : phoneText("Edit node"))
                    .toolbar {
                        if let tag = model.editing?.original {
                            ToolbarItem(placement: .primaryAction) {
                                Menu(phoneText("More"), systemImage: "ellipsis") {
                                    NodeActions(model: model, tag: tag, scope: .all, editing: true, delete: delete)
                                }
                            }
                        }
                    }
            }
        }
        .navigationBarTitleDisplayMode(.inline)
        .unusedProfile(model.store)
        .workspacePage()
        .navigationBarBackButtonHidden(unsaved)
        .toolbar {
            if unsaved {
                ToolbarItem(placement: .cancellationAction) {
                    CancelButton { model.closeInspector() }.disabled(model.inspectorBusy)
                }
            }
        }
    }

    private var unsaved: Bool {
        guard let edit = model.editing else { return model.inspectorDirty }
        return edit.changed && opened.map { $0.id != edit.id || $0.value != edit.value || $0.memberOf != edit.memberOf } ?? false
    }
}
