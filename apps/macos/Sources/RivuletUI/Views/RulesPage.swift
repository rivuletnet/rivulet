import AppKit
import RivuletControl
import SwiftUI

/// The rules in order, and beside them the details of the one that was clicked.
struct RulesPage: View {
    @Bindable var model: RulesModel
    @State private var revealMatch = 0
    @State private var deleting: RuleOrigin?
    @State private var deletingSet: String?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(spacing: 0) {
            controls
            Divider()
            if model.destination != nil {
                RuleQueryCard(model: model) {
                    model.tab = .rules
                    revealMatch &+= 1
                }
                Divider()
            }
            page
        }
        .disabled(model.undoing)
        .modifier(RuleLeaving(model: model))
        .modifier(RuleDeleting(model: model, deleting: $deleting))
        .confirmationDialog(
            L("从配置中删除规则集「%@」？", deletingSet ?? ""), isPresented: Binding(get: { deletingSet != nil }, set: { if !$0 { deletingSet = nil } }),
            titleVisibility: .visible
        ) {
            Button(L("删除规则集"), role: .destructive) { model.removeSet() }
            Button(L("取消"), role: .cancel) {}
        }
    }

    /// The list, and the panel at the width a node's has.
    private var page: some View {
        GeometryReader { geo in
            let edit = model.editing?.inPlace == true ? model.editing : nil
            let open = edit != nil || model.setEditor != nil
            // Too narrow for both, the panel lies over the list.
            let over = geo.size.width < 750
            let side = min(420, max(322, (geo.size.width * 0.43).rounded()))
            let room = open && !over ? geo.size.width - side - 14 : geo.size.width
            ZStack(alignment: .trailing) {
                Group {
                    switch model.tab {
                    case .rules: RulesList(model: model, revealMatch: revealMatch, beside: open && !over) { deleting = $0 }
                    case .ruleSets: RuleSetsList(model: model)
                    }
                }
                .frame(width: room)
                .transaction { if reduceMotion { $0.animation = nil } }
                .frame(maxWidth: .infinity, alignment: .leading)
                if open {
                    // The ground stays while what is on it changes.
                    ZStack {
                        if let edit {
                            RulePanel(model: model, edit: edit) { deleting = $0 }.id(edit.id).transition(.opacity)
                        } else if let editor = model.setEditor {
                            RuleSetPanel(model: model, editor: editor) { deletingSet = $0 }.id(ObjectIdentifier(editor)).transition(.opacity)
                        }
                    }
                    .animation(.easeOut(duration: 0.15), value: edit?.id)
                    .animation(.easeOut(duration: 0.15), value: model.setEditor.map(ObjectIdentifier.init))
                    .frame(width: side)
                    .editorPanel()
                }
            }
            .background(Color(nsColor: .controlBackgroundColor))
            .overlay(alignment: .bottom) {
                if let said = model.store.said { SaidLayer(said: said).padding(.trailing, open && !over ? side + 14 : 0) }
            }
            .animation(reduceMotion ? .easeOut(duration: 0.15) : .smooth(duration: 0.24), value: open)
        }
    }

    private var controls: some View {
        HStack(spacing: 12) {
            WorkspaceSegments(title: L("显示"), options: RulesModel.Tab.allCases, selection: Binding(get: { model.tab }, set: { tab in model.leave { $0.tab = tab } })) { tab, active in
                CountedSegment(title: tab.label, count: tab == .rules ? model.loaded ? model.list.count : nil : model.setsLoaded ? model.ruleSets.count : nil,
                               active: active)
            }
            Spacer(minLength: 0)
            HStack(spacing: 3) {
                SearchField(text: $model.search, prompt: model.store.runs ? L("筛选或查询域名、IP") : L("筛选"), findShortcut: true, inGlassBar: true)
                    .onSubmit { model.resolveSearch() }
                    .frame(minWidth: 110, maxWidth: 240)
                Divider().frame(height: 15).padding(.horizontal, 3)
                switch model.tab {
                case .rules:
                    action(L("添加规则"), icon: "plus") { model.add() }
                        .disabled(!model.store.status.isOpen)
                case .ruleSets:
                    if !model.store.followed {
                        action(L("添加规则集"), icon: "plus") { model.openSet(nil) }
                            .disabled(!model.store.status.isOpen)
                    }
                    if model.store.runs {
                        action(L("全部更新"), icon: "arrow.clockwise") { model.update(nil) }
                            .disabled(!model.updating.isEmpty || !model.ruleSets.contains { $0.type == .remote })
                    }
                }
            }
            .workspaceControlBar()
        }
        .padding(.horizontal, 18).padding(.vertical, 9)
    }

    private func action(_ title: String, icon: String? = nil, perform: @escaping () -> Void) -> some View {
        Button(action: perform) {
            HStack(spacing: 5) {
                if let icon { Image(systemName: icon) }
                Text(title)
            }
            .font(.system(size: 12.5, weight: .medium))
            .padding(.horizontal, 7).frame(height: 28).fixedSize()
        }
        .buttonStyle(OverviewButtonStyle(horizontalInset: 0))
    }
}

// MARK: - Rules

/// Asks before a rule goes, as everything that is deleted from the configuration does.
private struct RuleDeleting: ViewModifier {
    let model: RulesModel
    @Binding var deleting: RuleOrigin?

    func body(content: Content) -> some View {
        content.confirmationDialog(
            L("删除规则「%@」？", deleting.map { RuleText.title($0.rule) } ?? ""),
            isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }), presenting: deleting
        ) { o in
            if model.writes, model.removable(o) {
                Button(L("从配置文件删除"), role: .destructive) { model.remove(o, mode: .write, told: true) }
            }
            if model.store.runs { Button(L("临时去掉 1 小时")) { model.remove(o, mode: .temporary, duration: .hour) } }
            Button(L("取消"), role: .cancel) {}
        }
    }
}

struct RulesList: View {
    @Bindable var model: RulesModel
    let revealMatch: Int
    /// The details take a part of the page.
    let beside: Bool
    let delete: (RuleOrigin) -> Void
    @Environment(\.appearsActive) private var active
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ScrollViewReader { proxy in
            rowsList
                // The lines are there to scroll to only after the page came.
                .onAppear {
                    Task {
                        if let index = model.shown?.index { scroll(proxy, to: index, anchor: .center) } else { reveal(in: proxy, animated: false) }
                    }
                }
                .onChange(of: model.explanation?.matched?.id) { _, _ in reveal(in: proxy, animated: false) }
                .onChange(of: revealMatch) { _, _ in reveal(in: proxy, animated: true) }
                // What is found is shown from its first on.
                .onChange(of: model.search) { _, text in
                    if !text.isEmpty, let first = model.visible.first, model.destination == nil { scroll(proxy, to: first.index, anchor: .top) }
                }
                // Opened from elsewhere, or by a key: the row comes into sight, and a clicked one stays.
                .onChange(of: Shown(index: model.shown?.index, adding: model.adding != nil)) { was, now in
                    guard let index = now.index, index != was.index else { return }
                    if was.adding { follow(proxy) } else { scroll(proxy, to: index) }
                }
        }
    }

    /// A line goes by its name itself: given one that may be missing, the list finds none.
    private func scroll(_ proxy: ScrollViewProxy, to index: Int, anchor: UnitPoint? = nil) {
        if let line = model.layout.row(index) { proxy.scrollTo(line, anchor: anchor) }
    }

    /// The rule just added comes to the middle once the list has made room for it, clear of
    /// what is said at the foot of the page.
    private func follow(_ proxy: ScrollViewProxy) {
        Task {
            if !reduceMotion { try? await Task.sleep(for: .milliseconds(260)) }
            guard let index = model.shown?.index else { return }
            withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) { scroll(proxy, to: index, anchor: .center) }
            // Nothing moves on a screen that sleeps: it is there all the same.
            try? await Task.sleep(for: .milliseconds(200))
            if model.shown?.index == index { scroll(proxy, to: index, anchor: .center) }
        }
    }

    private struct Shown: Equatable { var index: Int?, adding: Bool }

    private func reveal(in proxy: ScrollViewProxy, animated: Bool) {
        // Looking up a destination never selects the row or opens an editor.
        withAnimation(animated && !reduceMotion ? .easeOut(duration: 0.18) : nil) {
            if let index = model.matchedIndex {
                scroll(proxy, to: index, anchor: .center)
            } else if model.explanation?.usedDefault == true {
                proxy.scrollTo("final", anchor: .bottom)
            }
        }
    }

    /// One chosen row is the one whose details show; several are for the menu.
    private var selection: Binding<Set<Int>> {
        Binding(get: { model.selection }, set: { chosen in
            guard chosen != model.selection else { return }
            if chosen.count == 1, let index = chosen.first { model.open(index) }
            else if chosen.count > 1 { model.leave { $0.close(); $0.selection = chosen } }
            guard model.selection != chosen else { return }
            // Asked first, the details stay on their rule. The table has to be told, or it takes
            // the clicked row for the chosen one and a second click on it for none.
            let kept = model.selection
            model.selection = chosen
            Task { if model.selection == chosen { model.selection = kept } }
        })
    }

    private var rowsList: some View {
        let rows = model.visible
        let whole = rows.count == model.list.count
        let lines = lines(whole ? nil : Set(rows.map(\.index)))
        let matched = model.matchedIndex
        // Rows can be dragged only when the list shows every rule in order.
        let reorderable = whole && model.writes && model.still && model.noting == nil
        let edges = edges(lines)
        return List(selection: selection) {
            ForEach(lines) { row in
                let i = row.line.rule, edge = edges[row.id] ?? .init(), space = i.map { space(of: $0, edge) } ?? .init()
                ListLine(model: model, line: row.line, matched: i != nil && i == matched, beside: beside, parted: edge.parted, space: space)
                    .tag(i ?? -1)
                    .selectionDisabled(i == nil)
                    // Nothing can be dropped above a line that cannot move, so what lies between can:
                    // it goes nowhere, and above it is the end of the rules before.
                    .moveDisabled(!reorderable || i.map { model.list[safe: $0]?.fileIndex == nil } ?? false)
                    .listRowBackground(RuleGround(model: model, index: i, matched: i != nil && i == matched, space: space))
                    .ruleLine()
            }
            .onMove { from, to in
                guard reorderable, active, lines == model.layout.rows,
                      let row = from.first, case .rule(let i)? = lines[safe: row]?.line,
                      let place = model.layout.place(of: i, droppedAt: to) else { return }
                model.move(from: i, to: place)
            }
            if !rows.isEmpty || model.loaded && model.list.isEmpty {
                FinalRow(model: model, matched: model.explanation?.usedDefault == true, beside: beside)
                    .overlay(alignment: .top) { if !rows.isEmpty { RuleDivider() } }
                    .ruleLine()
                    .id("final")
                    .selectionDisabled()
            }
        }
        // What is added, moved or taken away goes there; what is filtered is there at once.
        .animation(reduceMotion ? nil : .smooth(duration: 0.24), value: model.layout.rows)
        .animation(reduceMotion ? nil : .smooth(duration: 0.24), value: model.noting?.parts)
        .listStyle(.inset)
        // A line lower than the usual least would stand in the middle of it, off its dividers.
        .environment(\.defaultMinListRowHeight, 1)
        .background(OwnSelection())
        .alternatingRowBackgrounds(.disabled)
        .contextMenu(forSelectionType: Int.self) { ids in menu(model.list.filter { ids.contains($0.index) }) }
        .overlay {
            if rows.isEmpty && !model.list.isEmpty {
                ContentUnavailableView {
                    Label(L("没有匹配的规则"), systemImage: "magnifyingglass")
                } actions: {
                    Button(L("清除筛选")) { model.search = "" }
                }
            }
        }
    }

    /// The lines there are, or only these rules, without what is written around them. One that
    /// is about to be written stands above its rules.
    private func lines(_ only: Set<Int>?) -> [RuleLayout.Row] {
        var rows = model.layout.rows
        if let only {
            rows.removeAll { if case .rule(let i) = $0.line { !only.contains(i) } else { true } }
        } else if let note = model.noting, model.seam(note.at) == nil, let n = rows.firstIndex(where: { $0.line == .rule(note.at) }) {
            rows.insert(.init(id: "seam new", line: .seam(.init(at: note.at))), at: n)
        }
        return rows
    }

    /// The room over and under what a rule says. A comment comes as close to a name alone as to one
    /// with a line under it: the row keeps to its first line then, or has none to spare under it.
    private func space(of i: Int, _ edge: LineEdges) -> RowSpace {
        guard edge.over || edge.under, let o = model.list[safe: i] else { return .init() }
        let alone = RuleText.second(o.rule, comment: model.layout.beside(i), sets: model.ruleSets) == nil
        var space = RowSpace(top: edge.over ? 4 : nil, bottom: edge.under ? alone ? 0 : 4 : nil, first: alone && edge.over && !edge.under)
        // A field is higher than its words, and a row shows nothing past itself: this one lends what room it has.
        if edge.over, model.noting?.side == .above, model.noting?.at == i { space.top -= RuleSeam.room }
        if edge.under, model.noting?.side == .below, model.noting?.at == i + 1 { space.bottom = max(0, space.bottom - RuleSeam.room) }
        return space
    }

    /// What each line has over and under it. A comment goes with its rules: one under them is not
    /// parted from them, nor they from the one over them.
    private func edges(_ rows: [RuleLayout.Row]) -> [String: LineEdges] {
        var all: [String: LineEdges] = [:]
        for (over, row) in zip(rows, rows.dropFirst()) {
            switch (over.line, row.line) {
            case (.rule, .rule): all[row.id, default: .init()].parted = true
            case (.rule, .seam(let seam)):
                if seam.below == nil { all[row.id, default: .init()].parted = true } else { all[over.id, default: .init()].under = true }
            case (.seam(let seam), .rule): all[row.id, default: .init()].over = seam.above != nil || model.noting?.side == .above && model.noting?.at == seam.at
            case (.seam, .seam): break
            }
        }
        return all
    }

    @ViewBuilder
    private func menu(_ chosen: [RuleOrigin]) -> some View {
        let temporary = chosen.filter { $0.overlay != nil }
        if chosen.count == 1, let o = chosen.first {
            if o.overlay != nil {
                Button(L("撤销这条临时规则")) { act(on: o) { $0.end(o) } }
            } else {
                // The rules of a followed configuration are the other device's.
                if model.writes, o.fileIndex != nil { Button(o.disabled ? L("启用") : L("停用")) { act(on: o) { $0.setEnabled(o, o.disabled, told: true) } } }
                Button(L("删除…"), role: .destructive) { act(on: o) { _ in delete(o) } }
            }
            Divider()
            Button(L("在上面添加规则")) { model.add(at: o.index) }
            Button(L("在下面添加规则")) { model.add(at: o.index + 1, under: true) }
            if model.together(chosen) {
                Button(model.titled(chosen) ? RuleText.ui("edit_above") : RuleText.ui("note_above")) { model.note(over: chosen) }.disabled(!model.notable(over: chosen))
            }
            Divider()
        } else if model.together(chosen) {
            Button(model.titled(chosen) ? RuleText.ui("edit_above") : RuleText.ui("note_group")) { model.note(over: chosen) }.disabled(!model.notable(over: chosen))
            Divider()
        }
        if chosen.count > 1, !temporary.isEmpty {
            Button(L("撤销 %@ 条临时规则", temporary.count)) { temporary.forEach(model.revoke) }
            Divider()
        }
        Button(L("拷贝规则")) { copy(chosen.map { RuleText.pretty($0.rule) }) }
            .disabled(chosen.isEmpty)
    }

    /// Done to the rule whose details have changes, those are asked about first.
    private func act(on o: RuleOrigin, _ body: @escaping @MainActor (RulesModel) -> Void) {
        if model.shown?.index == o.index { model.leave(body) } else { body(model) }
    }
}

/// Around a line of the list: whether a divider is over it, and whether a comment on it is right
/// over or right under it.
private struct LineEdges {
    var parted = false, over = false, under = false
}

/// Over and under what a row says, less of it towards its own comment. The ground of a chosen row
/// reaches about as far to both sides, and leaves the dividers free.
struct RowSpace: Equatable {
    var top: CGFloat = 9, bottom: CGFloat = 8
    var ground = EdgeInsets(top: 2, leading: 10, bottom: 1, trailing: 10)
    /// Everything in the row stands on its first line, and not in the middle.
    var first: Bool

    init(top: CGFloat? = nil, bottom: CGFloat? = nil, first: Bool = false) {
        self.first = first
        let over = top ?? 7, under = bottom ?? 7
        if let top { (self.top, ground.top) = (top, 0) }
        if let bottom { (self.bottom, ground.bottom) = (bottom, 0) }
        ground.top += max(0, over - under - 3)
        ground.bottom += max(0, under - over - 3)
    }
}

/// A line of the list: a rule, or what is written between two of them.
private struct ListLine: View {
    let model: RulesModel
    let line: RuleLayout.Line
    let matched: Bool
    let beside: Bool
    let parted: Bool
    let space: RowSpace

    var body: some View {
        // A row holds one view, always. With a choice right in it the list counts its rows anew at
        // every change, forgets how high they are and shows others than it did.
        ZStack(alignment: .leading) {
            switch line {
            case .rule(let i): if let o = model.list[safe: i] { RuleRow(model: model, origin: o, matched: matched, beside: beside, space: space) }
            case .seam(let seam): RuleSeam(model: model, seam: seam)
            }
        }
        .overlay(alignment: .top) { if parted { RuleDivider() } }
    }
}

/// Between two rules, from their names to their figures.
struct RuleDivider: View {
    var body: some View { Divider().padding(.leading, RuleRow.indent) }
}

extension View {
    /// A row as high as what is in it, which draws its own dividers.
    fileprivate func ruleLine() -> some View { listRowInsets(.vertical, 0).listRowSeparator(.hidden) }
}

/// Sees for itself whether its rule is chosen, so that choosing one leaves the list alone.
private struct RuleGround: View {
    let model: RulesModel
    let index: Int?
    let matched: Bool
    let space: RowSpace

    var body: some View {
        if let index { RowGround(chosen: model.selection.contains(index), matched: matched, insets: space.ground) }
    }
}

/// One rule: number, name and its conditions in words; where it sends connections, worded
/// as the connections page does; how often it matched, with a short bar against the
/// busiest rule.
struct RuleRow: View {
    /// Where the names begin.
    static let indent: CGFloat = 38
    let model: RulesModel
    let origin: RuleOrigin
    let matched: Bool
    let beside: Bool
    let space: RowSpace

    var body: some View {
        let o = origin
        let hit = model.hit(o)
        let note = model.layout.beside(o.index)
        HStack(alignment: space.first ? .firstTextBaseline : .center, spacing: 12) {
            Text("\(o.index + 1)")
                .font(.system(size: 12, weight: matched ? .bold : .regular).monospacedDigit())
                .foregroundStyle(matched ? Color.accentColor : .secondary)
                .frame(minWidth: 26, alignment: .trailing)
                .accessibilityLabel(matched ? L("命中规则 %@", o.index + 1) : L("规则 %@", o.index + 1))
            VStack(alignment: .leading, spacing: 3) {
                // Without a name, the conditions are the title, and there is no second line.
                HStack(spacing: 6) {
                    Text(RuleText.title(o.rule))
                        .font(.system(size: 13, weight: matched ? .semibold : .regular))
                        .foregroundStyle(.primary)
                        .lineLimit(1).truncationMode(.tail)
                        .help(RuleText.conditions(o.rule))
                    StatusBadges(origin: o, finding: model.shadowed[o.index], now: model.now)
                }
                if let second = RuleText.second(o.rule, comment: note, sets: model.ruleSets) {
                    (o.name == nil && note != nil ? Text(note: second, size: 12) : Text(second).font(.system(size: 12)))
                        .foregroundStyle(Theme.t3).lineLimit(1).truncationMode(.tail)
                        .help(o.name == nil ? note ?? second : RuleText.conditions(o.rule))
                }
            }
            .layoutPriority(1)
            Spacer(minLength: 8)
            RouteWords(model: model, outbound: o.rule["to"]?.stringValue, reject: RuleText.isReject(o.rule),
                       drop: o.rule["method"]?.stringValue == "drop", brief: beside)
                .frame(width: beside ? 90 : 150, alignment: .leading)
            if model.store.runs {
                HitFigure(hits: hit?.hits, last: hit?.lastHitMs, top: model.topHits, now: model.now, full: !space.first)
                    .help(L("命中次数和上次命中时间"))
            }
        }
        .padding(.top, space.top).padding(.bottom, space.bottom)
        .opacity(o.disabled ? 0.45 : 1)
        .contentShape(Rectangle())
    }
}

/// The rest go to `route.final`: the default.
struct FinalRow: View {
    let model: RulesModel
    let matched: Bool
    let beside: Bool

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "arrow.turn.down.right")
                .font(.system(size: 12))
                .frame(width: 26, alignment: .trailing)
                .foregroundStyle(matched ? Color.accentColor : .secondary)
            VStack(alignment: .leading, spacing: 3) {
                Text(L("默认")).font(.system(size: 13, weight: .semibold))
                Text(L("上面的规则都没命中的连接")).font(.system(size: 12)).foregroundStyle(Theme.t3).lineLimit(1)
            }
            Spacer()
            if let f = model.final {
                RouteWords(model: model, outbound: f, reject: false, brief: beside).frame(width: beside ? 90 : 150, alignment: .leading)
            }
            if model.store.runs {
                HitFigure(hits: model.hits?.final.hits, last: model.hits?.final.lastHitMs, top: model.topHits, now: model.now)
            }
        }
        .padding(.top, RowSpace().top).padding(.bottom, RowSpace().bottom)
        .listRowBackground(matched ? Color.accentColor.opacity(0.12) : nil)
    }
}

/// What a chosen row lies on: the light ground of a chosen node, on which every colour of the
/// row stays as it is.
private struct RowGround: View {
    let chosen: Bool
    var matched = false
    var insets = RowSpace().ground
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        if chosen {
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .fill(Color.accentColor.opacity(scheme == .dark ? 0.22 : 0.14))
                .padding(insets)
        } else if matched {
            Color.accentColor.opacity(0.12)
        }
    }
}

/// Keeps the list it lies behind from drawing its own strong selection.
private struct OwnSelection: NSViewRepresentable {
    func makeNSView(context: Context) -> Finder { Finder() }
    func updateNSView(_ view: Finder, context: Context) { view.find() }

    final class Finder: NSView {
        override func viewDidMoveToWindow() { find() }
        override func layout() { super.layout(); find() }

        func find() {
            var above = superview
            while let view = above {
                if let table = Self.table(in: view) {
                    if table.selectionHighlightStyle != .none { table.selectionHighlightStyle = .none }
                    return
                }
                above = view.superview
            }
        }

        private static func table(in view: NSView) -> NSTableView? {
            (view as? NSTableView) ?? view.subviews.lazy.compactMap { table(in: $0) }.first
        }
    }
}

// MARK: - Rule sets

struct RuleSetsList: View {
    @Bindable var model: RulesModel

    private var selection: Binding<Set<String>> {
        Binding(get: { model.ruleSetSelection }, set: { chosen in
            guard chosen != model.ruleSetSelection else { return }
            if chosen.count == 1, let name = chosen.first { model.openSet(name) }
            else if chosen.count > 1 { model.leave { $0.close(); $0.ruleSetSelection = chosen } }
            guard model.ruleSetSelection != chosen else { return }
            let kept = model.ruleSetSelection
            model.ruleSetSelection = chosen
            Task { if model.ruleSetSelection == chosen { model.ruleSetSelection = kept } }
        })
    }

    var body: some View {
        let q = model.destination == nil ? model.search.trimmingCharacters(in: .whitespaces).lowercased() : ""
        let rows = q.isEmpty ? model.ruleSets : model.ruleSets.filter { $0.name.lowercased().contains(q) }
        ScrollViewReader { proxy in
            list(rows)
                // One a line of the log names, which may come before the page and before what it lists.
                .onAppear { Task { show(in: proxy) } }
                .onChange(of: model.ruleSets.isEmpty) { _, _ in Task { show(in: proxy) } }
                .onChange(of: model.ruleSetSelection) { _, _ in show(in: proxy) }
        }
    }

    private func show(in proxy: ScrollViewProxy) {
        if model.ruleSetSelection.count == 1, let name = model.ruleSetSelection.first { proxy.scrollTo(name) }
    }

    private func list(_ rows: [RuleSetStatus]) -> some View {
        List(selection: selection) {
            ForEach(rows) { r in RuleSetRow(model: model, status: r).tag(r.name)
                .listRowBackground(RowGround(chosen: model.ruleSetSelection.contains(r.name))) }
        }
        .listStyle(.inset)
        .background(OwnSelection())
        .alternatingRowBackgrounds(.disabled)
        .contextMenu(forSelectionType: String.self) { tags in
            if model.store.runs {
                let remote = model.ruleSets.filter { tags.contains($0.name) && $0.type == .remote }.map(\.name)
                Button(remote.count > 1 ? L("更新这 %@ 个", remote.count) : L("更新")) { model.update(remote) }
                    .disabled(remote.isEmpty || !model.updating.isDisjoint(with: remote))
            }
            Button(L("拷贝来源")) { copy(model.ruleSets.filter { tags.contains($0.name) }.map(\.source)) }
            let failed = model.ruleSets.filter { tags.contains($0.name) && $0.error != nil }
            if !failed.isEmpty {
                Button(L("拷贝错误信息")) { copy(failed.map { "\($0.name): \($0.error ?? "")" }) }
            }
        }
        .overlay {
            if model.ruleSets.isEmpty, !model.setsLoaded {
                EmptyView()
            } else if model.ruleSets.isEmpty {
                ContentUnavailableView(L("没有规则集"), object: .ruleSet)
            } else if rows.isEmpty {
                ContentUnavailableView {
                    Label(L("没有匹配的规则集"), systemImage: "magnifyingglass")
                } actions: {
                    Button(L("清除筛选")) { model.search = "" }
                }
            }
        }
    }
}

/// A rule set: its name, what it is and how much of it, when it last changed, or the failure
/// in red, and an update button under the pointer. The address is in the tooltip.
struct RuleSetRow: View {
    let model: RulesModel
    let status: RuleSetStatus
    @State private var hovering = false

    var body: some View {
        let r = status
        let v = RuleSetText.view(r, now: model.now, errorKind: model.failureKinds[r.name])
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 3) {
                Text(r.name).font(.system(size: 13, weight: .semibold)).lineLimit(1).truncationMode(.middle)
                // One that is not in use has none loaded: where it is from is what there is.
                Text(model.store.runs ? RuleSetText.line(r) : r.type == .local ? L("本地") : Ownership.host(r.source))
                    .font(.system(size: 12)).foregroundStyle(Theme.t3)
            }
            // Where the rules' names stand.
            .padding(.leading, RuleRow.indent)
            .layoutPriority(1)
            .help("\(r.name)\n\(r.source)")
            Spacer(minLength: 8)
            if model.store.runs { state(r, v) }
        }
        .padding(.vertical, 4)
        .contentShape(Rectangle())
        .onHover { hovering = $0 }
    }

    @ViewBuilder private func state(_ r: RuleSetStatus, _ v: RuleSetText.View) -> some View {
        if r.type == .remote {
            if model.updating.contains(r.name) {
                ProgressView().controlSize(.small)
            } else {
                Button {
                    model.update([r.name])
                } label: {
                    Image(systemName: "arrow.clockwise")
                }
                .buttonStyle(.borderless)
                .help(L("更新"))
                .opacity(hovering ? 1 : 0)
            }
        }
        Group {
            if v.tone == .danger {
                Text(v.short).foregroundStyle(Theme.danger)
            } else {
                Text(RuleSetText.updated(r, now: model.now)).foregroundStyle(Theme.t3)
            }
        }
        .font(.system(size: 12))
        .lineLimit(1)
        .help(v.status)
    }
}
