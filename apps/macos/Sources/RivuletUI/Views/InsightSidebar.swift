import RivuletControl
import SwiftUI

/// The insight window's left column, on its own: which page shows, and what of it. The
/// pages only read what is chosen here (`WindowModel.insightMode`, `LinkInvestigation`'s
/// filters, `DiscoveryReport.selection`), so it can change without them.
struct InsightSidebar: View {
    let window: WindowModel

    var body: some View {
        VStack(spacing: 0) {
            VStack(spacing: 2) {
                page(.links, "list.bullet", count: 0)
                page(.discoveries, "waveform.path.ecg", count: window.discovery.pressing)
            }.padding(.horizontal, 9).padding(.top, 2).padding(.bottom, 8)
            Theme.line.frame(height: 0.5).padding(.horizontal, 9)
            if let board = window.insightMode == .links ? window.board : nil {
                SubjectList(state: window.links, groups: board.groups, counts: board.counts, store: window.store, flows: board.model.flows).equatable()
            } else {
                ProblemList(window: window, report: window.discovery)
            }
        }
        .font(.system(size: 13)).lineLimit(1)
    }

    /// Neutral, so that it does not read as one more thing chosen below.
    private func page(_ mode: InsightMode, _ symbol: String, count: Int) -> some View {
        let on = window.insightMode == mode
        return Button { window.visit(mode) } label: {
            HStack(spacing: 9) {
                Image(systemName: symbol).font(.system(size: 13, weight: .medium)).frame(width: 18)
                    .foregroundStyle(on ? Theme.accentText : Theme.t2)
                Text(mode.title).fontWeight(on ? .semibold : .regular)
                Spacer(minLength: 0)
                if count > 0 {
                    Text(String(count)).font(.system(size: 11, weight: .semibold)).monospacedDigit()
                        .foregroundStyle(Theme.page).padding(.horizontal, 5).frame(minWidth: 18, minHeight: 18)
                        .background(Theme.reject, in: Capsule())
                        .accessibilityLabel(L("%@ 个正在发生的问题", count))
                }
            }
            .padding(.horizontal, 9).frame(height: 31).contentShape(Rectangle())
            .background { if on { RoundedRectangle(cornerRadius: 8, style: .continuous).fill(.primary.opacity(0.1)) } }
        }
        .buttonStyle(OverviewButtonStyle(horizontalInset: 0))
        .help(mode.title + (mode == .links ? "  ⌘1" : "  ⌘2"))
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

/// The apps, sites or outbounds of the connections listed. Each narrows the table, and one
/// of each kind can hold at once.
private struct SubjectList: View, Equatable {
    nonisolated static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.state === rhs.state && lhs.groups == rhs.groups && lhs.counts == rhs.counts
    }

    let state: LinkInvestigation
    let groups: [LinkPool.Group]
    let counts: [[LinkKey]: Int]
    let store: KernelStore
    let flows: ConnectionsModel
    /// The order when the pointer came over the list, so that nothing moves under it.
    @State private var held: [LinkKey]?

    private var axis: LinkKey.Axis { state.axis.axis }

    private var rows: [LinkPool.Group] {
        // What is chosen stays listed when nothing of it is left.
        let missing = state.filters.filter { point in point.id.axis == axis && !groups.contains { $0.id == point.id } }
        let all = missing.map { LinkPool.Group($0) } + groups
        guard let held else { return all }
        let by = Dictionary(all.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let kept = Set(held)
        return held.compactMap { by[$0] } + all.filter { !kept.contains($0.id) }
    }

    var body: some View {
        VStack(spacing: 0) {
            WorkspaceSegments(title: L("按对象查看"), options: [LinkInvestigation.IndexAxis.source, .site, .exit],
                              selection: Bindable(state).axis) { axis, _ in
                Text(axis.title).frame(width: 56, height: 25)
            }.frame(height: 48)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 1) {
                    pins
                    let chosen = state.filters.contains { $0.id.axis == axis }
                    row(selected: !chosen, help: L("全部%@", state.axis.title)) { state.clear(axis) } label: {
                        Image(systemName: "list.bullet").font(.system(size: 12)).foregroundStyle(Theme.t2).frame(width: 20)
                        Text(L("全部"))
                        Spacer(minLength: 0)
                        count(groups.reduce(0) { $0 + $1.count }).opacity(flows.loaded ? 1 : 0)
                    }
                    ForEach(rows) { group in item(group) }
                }.padding(.horizontal, 9).padding(.bottom, 15)
            }
            .onHover { inside in held = inside ? rows.map(\.id) : nil }
            .onChange(of: state.axis) { held = nil }
        }
    }

    private func item(_ group: LinkPool.Group) -> some View {
        let point = group.point
        return row(selected: state.filters.contains { $0.id == group.id }, help: point.title) { state.toggle(point) } label: {
            LinkIdentity(point: point, size: 20)
            Text(point.title).truncationMode(.middle)
            Spacer(minLength: 0)
            if let trouble = group.trouble {
                ConditionMark(trouble, store: store)
            } else if !group.troubled.isEmpty && state.status != .failed {
                TroubledCount(hosts: group.troubled).font(.system(size: 11.5))
            }
            count(group.count)
        }
        .contextMenu {
            Button(L("只看它"), systemImage: "line.3.horizontal.decrease.circle") { state.narrow(to: point) }
            LinkPinButton(state: state, points: [point])
            RerouteSiteButton(flows: flows, point: point)
            Button(L("拷贝名称"), systemImage: "doc.on.doc") { copy([point.title]) }
        }
    }

    private func count(_ value: Int) -> some View {
        Text(String(value)).font(.system(size: 11.5)).monospacedDigit().foregroundStyle(Theme.t3).fixedSize()
            .frame(minWidth: 18, alignment: .trailing)
    }

    private func row<Label: View>(selected: Bool, help: String, action: @escaping () -> Void, @ViewBuilder label: () -> Label) -> some View {
        Button(action: action) {
            HStack(spacing: 8, content: label)
                .foregroundStyle(selected ? Theme.accentText : Theme.t1)
                .padding(.horizontal, 9).frame(height: 30).contentShape(Rectangle())
                .background { if selected { SidebarSelection() } }
        }
        .buttonStyle(OverviewButtonStyle(horizontalInset: 0)).help(help)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    /// Only for those who pinned something.
    @ViewBuilder private var pins: some View {
        if !state.watches.isEmpty || !state.scenes.isEmpty {
            Text(L("固定")).font(.system(size: 11.5, weight: .medium)).foregroundStyle(Theme.t3).padding(.leading, 9).padding(.top, 2).padding(.bottom, 3)
            ForEach(state.watches) { watch in
                PinnedRow(name: watch.title, point: watch.points.count == 1 ? watch.points.first : nil, note: nil, count: counts[watch.id] ?? 0,
                          selected: Set(watch.id) == Set(state.current.id)) {
                    state.follow(watch.points)
                } remove: { state.toggleWatch(watch.points) }
            }
            ForEach(state.scenes) { scene in
                let trace = scene.trace
                PinnedRow(name: trace.host.title, point: trace.source,
                          note: TimelineRows.clock(trace.row.startedMs, seconds: true) + "  " + trace.source.title, count: nil,
                          selected: state.reference?.id == scene.id && state.inspected == nil) {
                    state.recall(scene)
                } remove: { state.toggleScene(scene) }
            }
            Theme.line.frame(height: 0.5).padding(.horizontal, 9).padding(.vertical, 7)
        }
    }
}

private struct PinnedRow: View {
    let name: String
    let point: LinkPoint?
    let note: String?
    let count: Int?
    let selected: Bool
    let choose: () -> Void
    let remove: () -> Void
    @State private var hover = false

    var body: some View {
        HStack(spacing: 4) {
            Button(action: choose) {
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 8) {
                        if let point { LinkIdentity(point: point, size: 20) }
                        else { Image(systemName: "link").frame(width: 20).foregroundStyle(.secondary) }
                        Text(name).truncationMode(.middle)
                        Spacer(minLength: 0)
                    }
                    if let note { Text(note).font(.caption).foregroundStyle(Theme.t3).padding(.leading, 28) }
                }.contentShape(Rectangle())
            }.buttonStyle(.plain).accessibilityAddTraits(selected ? .isSelected : [])
            if hover {
                Button(action: remove) { Image(systemName: "xmark.circle.fill").foregroundStyle(Theme.t3) }
                    .buttonStyle(.plain).help(L("取消固定")).accessibilityLabel(L("取消固定"))
            } else if let count {
                Text(String(count)).foregroundStyle(Theme.t3).font(.system(size: 11.5)).monospacedDigit().help(RivuletLanguage.current.count(.connections, count))
            }
        }.padding(.horizontal, 9).frame(height: note == nil ? 30 : 43)
        .foregroundStyle(selected ? Theme.accentText : Theme.t1)
        .background { if selected { SidebarSelection() } else if hover { RoundedRectangle(cornerRadius: 8).fill(Theme.fill) } }
        .contentShape(Rectangle()).onHover { hover = $0 }.help(name)
        .contextMenu { Button(L("取消固定"), action: remove) }
    }
}

/// The problems, those that hold now first and the others under their day.
private struct ProblemList: View {
    let window: WindowModel
    let report: DiscoveryReport

    var body: some View {
        let _ = window.tick / 60
        let now = Date()
        let query = report.search.trimmingCharacters(in: .whitespaces)
        let problems = report.listed.filter { query.isEmpty || words($0).title.localizedCaseInsensitiveContains(query) }
        if problems.isEmpty {
            Group {
                if !window.store.status.isOpen { Color.clear }
                else if report.loaded { Text(query.isEmpty ? L("没有问题") : L("没有匹配的问题")).foregroundStyle(Theme.t3) }
                else { ProgressView().controlSize(.small) }
            }.font(.callout).frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            ScrollViewReader { scroll in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 1) {
                        ForEach(ProblemDay.group(problems, now: now)) { day in
                            Text(day.title).font(.system(size: 11.5, weight: .medium)).foregroundStyle(Theme.t3)
                                .padding(.leading, 9).padding(.top, 12).padding(.bottom, 3).accessibilityAddTraits(.isHeader)
                            ForEach(day.problems, id: \.id) { row($0, now: now).id($0.id) }
                        }
                    }.padding(.horizontal, 9).padding(.bottom, 15)
                }
                .onChange(of: report.selection, initial: true) { _, id in if let id { scroll.scrollTo(id) } }
            }
        }
    }

    private func words(_ problem: InsightProblem) -> ProblemWords { window.store.words(problem) }

    private func row(_ problem: InsightProblem, now: Date) -> some View {
        let words = words(problem), selected = report.selection == problem.id
        return Button { report.select(selected ? nil : problem.id) } label: {
            HStack(spacing: 9) {
                ProblemMark(words: words).frame(width: 18)
                VStack(alignment: .leading, spacing: 2) {
                    Text(words.title).foregroundStyle(selected ? Theme.accentText : Theme.t1).truncationMode(.middle)
                    Text(words.when(now)).font(.system(size: 11.5)).monospacedDigit().foregroundStyle(OverviewCaption())
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 9).frame(height: 42).contentShape(Rectangle())
            .background { if selected { SidebarSelection() } }
        }
        .buttonStyle(OverviewButtonStyle(horizontalInset: 0)).help(words.title + "\n" + words.full(now))
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}
