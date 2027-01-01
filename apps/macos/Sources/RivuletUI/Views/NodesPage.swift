import AppKit
import RivuletControl
import SwiftUI

/// Organised by what one does here: pick a group (or a node source) on the left, see its
/// members on the right with their latency, click one to switch to it. Every node is
/// under 全部节点. Group editing and adding a node take over the window.
struct NodesPage: View {
    @Bindable var model: NodesModel
    @Environment(\.accessibilityReduceMotion) private var reducedMotion
    @State private var deleting: String?
    @State private var discardComponent = false
    @State private var scope: NodeScope?
    @State private var search = ""
    @State private var order = NodeMarks.Order.config
    /// Opens the import that adds nodes to the configuration shown.
    let addNodes: () -> Void

    var body: some View {
        let store = model.store
        let sources = store.summary.subscriptions
        // A node source's own group is the source's entry.
        let sourceNames = Set(sources)
        let groups = store.allGroups.filter { !sourceNames.contains($0) }
        let inventory = NodeDirectory.Inventory(store)
        let current = NodeDirectory.resolve(scope, groups: groups, sources: sources, provider: store.managed != nil)
        let inspecting = model.editing != nil && model.editing?.kind != .group && model.editing?.creationScope == nil
        GeometryReader { geo in
            let compact = geo.size.width < 750
            HStack(spacing: 0) {
                HStack(alignment: .top, spacing: compact ? 12 : 16) {
                    if !inspecting && model.source == nil {
                        ScopeList(
                            model: model, groups: groups, sources: sources, scope: current, total: inventory.all.count,
                            addSource: addNodes, delete: { deleting = $0 }, pick: pick)
                            .frame(width: min(204, max(156, (geo.size.width * 0.235).rounded())))
                    }
                    MemberCard(model: model, scope: current, inventory: inventory, search: $search, order: $order) { deleting = $0 }
                        .frame(minWidth: 0, maxWidth: .infinity)
                        .disabled(model.inspectorDirty || model.inspectorBusy)
                }
                .padding(compact ? 13 : 18)
                if let source = model.source {
                    SourceInspector(model: model, tag: source)
                        .frame(width: min(420, max(316, (geo.size.width * 0.44).rounded())))
                        .editorPanel()
                } else if inspecting {
                    ComponentEditor(model: model, delete: { deleting = $0 }) {
                        if model.inspectorDirty { discardComponent = true } else { closeComponent() }
                    }
                    .frame(width: min(420, max(322, (geo.size.width * 0.43).rounded())))
                    .editorPanel()
                }
            }
            .animation(reducedMotion ? nil : .smooth(duration: 0.24), value: model.source != nil || inspecting)
        }
        .confirmationDialog(L("放弃未保存的节点更改？"), isPresented: $discardComponent, titleVisibility: .visible) {
            Button(L("放弃更改"), role: .destructive) { closeComponent() }
            Button(L("继续编辑"), role: .cancel) {}
        }
        .onChange(of: model.source, initial: true) { _, source in
            if let source { pick(.source(source)) }
        }
        .onChange(of: model.initialScope, initial: true) { _, target in
            guard let target else { return }
            pick(target)
            model.initialScope = nil
        }
        .onChange(of: current) { _, _ in search = "" }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .confirmationDialog(
            L("删除「%@」？", deleting ?? ""), isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
            presenting: deleting
        ) { tag in
            if model.deleteProblem(tag).isEmpty {
                if model.isSource(tag) {
                    Button(L("删除"), role: .destructive) { model.deleteSource(tag) }
                } else if model.canWriteDelete(tag) {
                    Button(L("从配置文件删除"), role: .destructive) { model.delete(tag, mode: .write) }
                }
                if model.store.runs, !model.isSource(tag) { Button(L("临时去掉 1 小时")) { model.delete(tag, mode: .temporary) } }
            } else {
                Button(L("好")) {}
            }
            Button(L("取消"), role: .cancel) {}
        } message: { tag in
            Text(model.deleteMessage(tag))
        }
    }

    private func closeComponent() {
        model.editing = nil
        model.selection = nil
    }

    private func pick(_ target: NodeScope) {
        scope = target
        search = ""
    }
}

/// The left column: groups with the node each has chosen, node sources with their node
/// count, and every node.
struct ScopeList: View {
    let model: NodesModel
    let groups: [String]
    let sources: [String]
    let scope: NodeScope
    let total: Int
    let addSource: () -> Void
    let delete: (String) -> Void
    let pick: (NodeScope) -> Void
    // The hover surface fits the row. Leave just the selection shadow outside it.
    private let shadowMargin: CGFloat = 8
    @AppStorage("NodeGroupsExpanded") private var groupsOpen = true
    @AppStorage("NodeSourcesExpanded") private var sourcesOpen = true
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let store = model.store
        VStack(spacing: 7) {
            entry(.all, title: L("全部节点"), detail: nil, count: total > 0 || store.configurationRead ? total : nil)
                .padding(.horizontal, shadowMargin)
            ScrollViewReader { position in
                ScrollView {
                    VStack(alignment: .leading, spacing: 2) {
                        // Of a followed configuration the groups are the other device's.
                        heading(L("分组"), open: $groupsOpen, action: L("新建组"), empty: groups.isEmpty,
                                create: store.followed ? nil : { model.beginNewGroup() })
                        if groupsOpen {
                            ForEach(groups, id: \.self) { g in
                                let chosen = store.selected(g)
                                entry(
                                    .group(g), title: g, detail: store.runs ? selection(chosen, udp: store.udpMember(g)) : nil,
                                    count: store.members(g).count,
                                    latency: chosen.flatMap { store.role($0) == .block ? nil : store.latency($0) })
                                    .id(NodeScope.group(g))
                            }
                        }
                        heading(L("订阅来源"), open: $sourcesOpen, action: L("添加订阅"), empty: sources.isEmpty && store.managed == nil, create: addSource)
                            .padding(.top, 8)
                        if sourcesOpen {
                            if let provider = SourceOverview(providerOf: store) { entry(.provider, provider) }
                            ForEach(sources, id: \.self) { entry(.source($0), SourceOverview(model: model, tag: $0)) }
                        }
                    }
                    .padding(.horizontal, shadowMargin)
                    .padding(.bottom, shadowMargin)
                    .animation(reduceMotion ? nil : .smooth(duration: 0.20), value: groupsOpen)
                    .animation(reduceMotion ? nil : .smooth(duration: 0.20), value: sourcesOpen)
                }
                .onChange(of: scope) { _, newScope in
                    switch newScope {
                    case .group: groupsOpen = true
                    case .source, .provider: sourcesOpen = true
                    case .all: return
                    }
                    position.scrollTo(newScope)
                }
            }
        }
        .padding(.horizontal, -shadowMargin)
    }

    private func entry(_ target: NodeScope, _ source: SourceOverview) -> some View {
        entry(target, title: source.tag, detail: source.directoryCaption, count: source.count, warn: source.failed)
            .id(target)
            .contextMenu {
                if !source.local {
                    Button(L("更新")) { source.update(model) }.disabled(source.updating || !model.store.status.isOpen)
                }
                if source.editable {
                    Button(L("清洗…")) { source.open(.cleaning, in: model) }
                    Button(L("编辑订阅…")) { source.open(.settings, in: model) }
                    Divider()
                    Button(L("删除这个来源…"), role: .destructive) { delete(source.tag) }
                }
            }
    }

    private func selection(_ tag: String?, udp: String?) -> String {
        guard let tag else { return "—" }
        let name = NodeName.short(tag, sources: sources)
        guard let udp else { return name }
        return name + " · UDP " + NodeName.short(udp, sources: sources)
    }

    private func heading(
        _ title: String, open: Binding<Bool>, action: String, empty: Bool, create: (() -> Void)?
    ) -> some View {
        HStack(spacing: 2) {
            if !empty {
                Button { open.wrappedValue.toggle() } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold))
                            .rotationEffect(.degrees(open.wrappedValue ? 90 : 0))
                            .frame(width: 10).accessibilityHidden(true)
                        Text(title)
                        Spacer(minLength: 0)
                    }
                    .padding(.horizontal, 9).frame(height: 26).contentShape(Rectangle())
                }
                .accessibilityValue(open.wrappedValue ? L("已展开") : L("已收起"))
                .help((open.wrappedValue ? L("收起") : L("展开")) + title)
            }
            if let create {
                Button(action: create) {
                    HStack(spacing: 6) {
                        Image(systemName: "plus").font(.system(size: 12, weight: .medium))
                        if empty { Text(action); Spacer(minLength: 0) }
                    }
                    .padding(.horizontal, 9).frame(height: 26).contentShape(Rectangle())
                }
                .accessibilityLabel(action).help(action)
                .disabled(!model.store.status.isOpen || model.store.catalog.isEmpty)
            }
        }
        .buttonStyle(OverviewButtonStyle(horizontalInset: 0))
        .font(.system(size: 12, weight: .medium))
        .foregroundStyle(empty ? Theme.accentText : Theme.t3)
    }

    private func entry(
        _ s: NodeScope, title: String, detail: String?, count: Int?, warn: Bool = false, latency: LatencyResult? = nil
    ) -> some View {
        let on = s == scope
        return Button { pick(s) } label: {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    if s == .all {
                        Image(systemName: "square.grid.2x2")
                            .font(.system(size: 13, weight: .medium))
                            .foregroundStyle(on ? Theme.accentText : Theme.t2)
                            .accessibilityHidden(true)
                    }
                    Text(title).font(.system(size: 13, weight: on ? .medium : .regular))
                        .foregroundStyle(on ? Theme.accentText : Theme.t1).lineLimit(1).truncationMode(.middle)
                    if warn { Image(systemName: "exclamationmark.triangle.fill").font(.system(size: 10)).foregroundStyle(Theme.reject) }
                    Spacer(minLength: 4)
                    if let count { Text("\(count)").font(.system(size: 12).monospacedDigit()).foregroundStyle(Theme.t3).fixedSize() }
                }
                if let detail {
                    HStack(spacing: 6) {
                        Text(detail).font(.system(size: 12)).foregroundStyle(Theme.t3).lineLimit(1).truncationMode(.middle)
                        Spacer(minLength: 4)
                        if let latency {
                            NodeLatency(result: latency).lineLimit(1).layoutPriority(1)
                        }
                    }
                }
            }
            .padding(.horizontal, 10).padding(.vertical, detail == nil ? 9 : 7)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background {
                if on { SidebarSelection().transition(.opacity) }
            }
            .animation(reduceMotion ? nil : .easeOut(duration: 0.16), value: on)
            .contentShape(Rectangle())
        }
        .buttonStyle(OverviewButtonStyle(horizontalInset: 0))
        .help([title, detail].compactMap { $0 }.joined(separator: "\n"))
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

/// A small search field with its magnifier.
struct SearchField: View {
    @Binding var text: String
    var prompt = L("搜索")
    var findShortcut = false
    var inGlassBar = false
    @FocusState private var focused: Bool

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: inGlassBar ? 16 : 7, style: .continuous)
        HStack(spacing: 5) {
            Image(systemName: "magnifyingglass").font(.system(size: 11)).foregroundStyle(inGlassBar ? Theme.t2 : Theme.t4)
            TextField(prompt, text: $text).textFieldStyle(.plain).font(.system(size: 13))
                .focused($focused)
            if !text.isEmpty {
                Button { text = ""; focused = true } label: { Image(systemName: "xmark.circle.fill").foregroundStyle(Theme.t3) }
                    .buttonStyle(.plain)
                    .accessibilityLabel(L("清除搜索"))
                    .help(L("清除搜索"))
            }
        }
        .background {
            if findShortcut {
                Button(L("查找")) { focused = true }
                    .keyboardShortcut("f", modifiers: .command).hidden()
            }
        }
        .padding(.horizontal, inGlassBar ? 10 : 8).padding(.vertical, 5)
        .background(inGlassBar && !focused ? Color.clear : Theme.fill, in: shape)
        .overlay {
            if focused {
                shape.strokeBorder(inGlassBar ? Theme.accentText : Color.accentColor, lineWidth: inGlassBar ? 1 : 1.5)
                    .allowsHitTesting(false)
            }
        }
    }
}
