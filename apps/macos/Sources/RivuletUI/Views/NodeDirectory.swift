import RivuletControl
import SwiftUI

struct MemberCard: View {
    let model: NodesModel
    let scope: NodeScope
    let inventory: NodeDirectory.Inventory
    @Binding var search: String
    @Binding var order: NodeMarks.Order
    let delete: (String) -> Void
    @State private var origin = NodeDirectory.Origin.any
    @AppStorage(NodePresentation.preference) private var details = true

    var body: some View {
        let store = model.store
        let (title, members, group) = contents
        let query = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let byOrigin = scope == .all && origin != .any && !store.summary.subscriptions.isEmpty
        let candidates = byOrigin ? inventory.members(from: origin) : members
        let filtered = !query.isEmpty || byOrigin
        let shown = store.arrange(candidates, search: query, order: order)
        let udp = group.flatMap(store.udpMember)
        let targets = NodeDirectory.probeTargets(group: group, shown: shown, filtered: filtered)
        GeometryReader { proxy in
            let width = proxy.size.width - 12
            let compact = width < 520 || proxy.size.height < 460
            let gap: CGFloat = compact ? 7 : 9
            VStack(spacing: compact ? 11 : 15) {
                if let shown = overview, model.source == nil, model.editing == nil {
                    SourceSummary(model: model, source: shown, width: proxy.size.width)
                }
                VStack(alignment: .leading, spacing: compact ? 7 : 11) {
                    header(title, total: members.count, width: width, targets: targets, filtered: filtered)
                        .padding(.horizontal, 6)
                    ScrollView {
                        LazyVGrid(columns: [GridItem(.adaptive(minimum: compact ? 146 : 166), spacing: gap)], spacing: gap) {
                            ForEach(shown, id: \.self) { tag in
                                NodeTile(model: model, tag: tag, scope: scope, group: group, chosen: model.chosen(tag, in: group), udp: tag == udp,
                                         split: udp != nil, details: details, compact: compact, delete: delete)
                                    .contextMenu { NodeActions(model: model, tag: tag, scope: scope, delete: delete) }
                            }
                        }
                        .padding(6)
                    }
                    .id(origin)
                    .id(scope)
                    .scrollIndicators(.automatic)
                    .overlay {
                        if members.isEmpty, store.status.isOpen, !store.configurationRead {
                            EmptyView()
                        } else if members.isEmpty {
                            ContentUnavailableView(store.status.isOpen ? (scope == .all ? L("没有节点") : L("没有成员")) :
                                TextTable.text(.word, "io_kind.not connected"), object: .node)
                        } else if shown.isEmpty {
                            ContentUnavailableView {
                                Label(L("没有匹配的节点"), systemImage: "magnifyingglass")
                            } actions: {
                                Button(L("清除筛选")) { search = ""; origin = .any }
                            }
                        }
                    }
                }
            }
        }
        .onChange(of: scope) { origin = .any }
        .task(id: SourceNodes(source: source, nodes: source == nil ? [] : members, open: store.status.isOpen)) {
            if let source, store.status.isOpen { await model.loadFailing(of: source) }
        }
        .onChange(of: store.summary.subscriptions.isEmpty) { _, empty in
            if empty { origin = .any }
        }
    }

    private func header(_ title: String, total: Int, width: CGFloat, targets: [String]?, filtered: Bool) -> some View {
        let style = IntegerFormatStyle<Int>.number.locale(RivuletLanguage.current.locale)
        let count = filtered ? "\((targets?.count ?? 0).formatted(style)) / \(total.formatted(style))" : total == 0 && !model.store.configurationRead ? "" : total.formatted(style)
        let compact = width < 470
        let fieldWidth = min(210, width * 0.28)
        // Keep the field editor in one hierarchy as the result count changes.
        let layout = compact ? AnyLayout(VStackLayout(alignment: .leading, spacing: 9))
                             : AnyLayout(HStackLayout(spacing: 12))
        return layout {
            heading(title, count: count)
                .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: 3) {
                SearchField(text: $search, prompt: L("搜索节点"), findShortcut: model.source == nil, inGlassBar: true)
                    .frame(minWidth: compact ? 76 : fieldWidth, maxWidth: compact ? .infinity : fieldWidth)
                displayMenu
                if model.store.runs {
                    Divider().frame(height: 15).padding(.horizontal, 2)
                    testButton(targets, filtered: filtered, iconOnly: width < (filtered ? 552 : 508))
                }
                if groupOrAll && model.source == nil && model.editing == nil {
                    Divider().frame(height: 15).padding(.horizontal, 3)
                    if case .group(let tag) = scope, !model.store.followed {
                        editButton(L("编辑组")) { model.selection = tag }
                    }
                    Button { model.beginNewNode(in: scope) } label: {
                        Image(systemName: "plus").font(.system(size: 14, weight: .medium))
                            .frame(width: 28, height: 28).contentShape(Rectangle())
                    }
                    .buttonStyle(OverviewButtonStyle(horizontalInset: 0))
                    .accessibilityLabel(L("添加节点")).help(L("添加节点"))
                    .disabled(!model.store.status.isOpen || model.nodeTypes.isEmpty)
                }
            }
            .workspaceControlBar()
        }
    }

    /// What the nodes that failed all week are asked about again for.
    private struct SourceNodes: Equatable {
        let source: String?, nodes: [String], open: Bool
    }

    private var source: String? {
        if case .source(let tag) = scope { return tag }
        return nil
    }

    private var overview: SourceOverview? {
        switch scope {
        case .source(let tag): SourceOverview(model: model, tag: tag)
        case .provider: SourceOverview(providerOf: model.store)
        case .group, .all: nil
        }
    }

    private var groupOrAll: Bool {
        switch scope {
        case .source, .provider: false
        case .group, .all: true
        }
    }

    private func heading(_ title: String, count: String) -> some View {
        let caption = subtitle(count)
        return VStack(alignment: .leading, spacing: 3) {
            HStack(alignment: .firstTextBaseline, spacing: 7) {
                Text(title).font(.system(size: 17, weight: .semibold)).lineLimit(1).truncationMode(.middle)
                if !groupOrAll && model.source == nil {
                    Text(count).font(.system(size: 13)).monospacedDigit().foregroundStyle(.secondary)
                    if let source, let failing = model.failing[source] {
                        Button { model.cleanFailing(of: source) } label: {
                            Text(L("%@ 个一周不通", failing.nodes.count)).font(.system(size: 11.5)).monospacedDigit()
                                .foregroundStyle(Theme.t3).contentShape(Rectangle())
                        }
                        .buttonStyle(OverviewButtonStyle()).fixedSize()
                        .help(failing.nodes.map { NodeName.short($0, source: source) }.joined(separator: "\n"))
                    }
                }
            }
            if scope == .all && !model.store.summary.subscriptions.isEmpty {
                Menu {
                    Picker(L("来源"), selection: $origin) {
                        ForEach(NodeDirectory.Origin.allCases, id: \.self) { item in
                            Text(item.rawValue).tag(item)
                        }
                    }.pickerStyle(.inline)
                } label: {
                    HStack(spacing: 4) {
                        Text(origin.rawValue)
                        Image(systemName: "chevron.down").font(.system(size: 9, weight: .medium))
                        Text(caption.isEmpty ? "" : "· \(caption)").monospacedDigit()
                    }
                    .font(.system(size: 11.5)).lineLimit(1)
                    .foregroundStyle(origin == .any ? Theme.t3 : Theme.accentText)
                }
                .menuStyle(.button).menuIndicator(.hidden).buttonStyle(OverviewButtonStyle())
                .accessibilityLabel(L("筛选来源")).accessibilityValue(origin.rawValue)
            } else if groupOrAll || model.source != nil {
                Text(caption).font(.system(size: 11.5)).monospacedDigit()
                    .foregroundStyle(.secondary).lineLimit(1)
            }
        }
        .help(title + "\n" + caption)
    }

    private func editButton(_ title: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title).font(.system(size: 12.5, weight: .medium))
                .padding(.horizontal, 6).frame(height: 28).contentShape(Rectangle())
        }
        .buttonStyle(OverviewButtonStyle(horizontalInset: 0))
        .fixedSize()
    }

    private var displayMenu: some View {
        Menu {
            Toggle(L("显示协议"), isOn: $details)
            Divider()
            Picker(L("排序"), selection: $order) {
                ForEach(NodeMarks.Order.allCases.filter { model.store.runs || $0 != .latency }, id: \.self) { Text($0.label).tag($0) }
            }.pickerStyle(.inline)
            if case .source(let tag) = scope {
                Divider()
                Button(L("订阅详情…"), systemImage: "info.circle") { model.selection = tag; model.sourceTab = .nodes }
                if model.store.editable(tag) {
                    Button(L("清洗…"), systemImage: "line.3.horizontal.decrease.circle") { model.selection = tag; model.sourceTab = .cleaning }
                }
            }
        } label: {
            Image(systemName: order == .config ? "slider.horizontal.3" : "arrow.up.arrow.down")
                .font(.system(size: 14)).frame(width: 29, height: 28)
                .contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(OverviewButtonStyle(horizontalInset: 0)).menuIndicator(.hidden)
        .help(L("显示与排序 · ") + order.label).accessibilityLabel(L("显示与排序")).accessibilityValue(order.label)
    }

    private func testButton(_ targets: [String]?, filtered: Bool, iconOnly: Bool) -> some View {
        let label = filtered ? L("测 %@ 个", targets?.count ?? 0) : TextTable.text(.word, "group_switch_reason.probe")
        return Button {
            if let targets { model.store.test(targets) }
        } label: {
            HStack(spacing: 5) {
                Image(systemName: "speedometer").font(.system(size: 15))
                if !iconOnly {
                    Text(label).monospacedDigit().font(.system(size: 12.5, weight: .medium))
                }
            }
            .padding(.horizontal, 6).frame(height: 28).contentShape(Rectangle())
        }
        .buttonStyle(OverviewButtonStyle(horizontalInset: 0))
        .fixedSize().accessibilityLabel(label)
        .disabled(!model.store.status.isOpen || targets == nil)
        .help(filtered ? L("只测匹配的 %@ 个节点", targets?.count ?? 0) : L("对当前范围的所有节点测速"))
    }

    /// Title, member tags, and the group a click switches in.
    private var contents: (String, [String], String?) {
        let store = model.store
        switch scope {
        case .group(let g):
            return (g, store.members(g), g)
        case .source(let t):
            let name = model.source == nil ? L("节点列表标题") : t
            return (name, store.members(t), store.selected(t) != nil ? t : nil)
        case .provider:
            return (L("节点列表标题"), store.providerNodes, nil)
        case .all:
            return (L("全部节点"), inventory.all, nil)
        }
    }

    private func subtitle(_ count: String) -> String {
        let store = model.store
        // Not read yet.
        guard !count.isEmpty else { return "" }
        switch scope {
        case .group(let g):
            var parts = [L("%@ · %@ 个", store.typeLabel(g) ?? TextTable.text(.objectKind, "group"), count)]
            if let auto = store.autoState(g, now: Date()) { parts.append(auto) }
            return parts.joined(separator: " · ")
        case .source, .provider, .all:
            return L("%@ 个", count)
        }
    }
}
