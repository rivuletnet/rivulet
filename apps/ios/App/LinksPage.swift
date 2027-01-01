import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// The connections: what each moves now stands in one column at the right. The controls
/// above them leave when the list is read down, and come back when it is pulled up.
struct LinksPage: View {
    let window: WindowModel
    @Bindable var state: LinkInvestigation
    let board: LinkBoard
    /// Over another page, for what that page is about.
    var pushed = false
    @State private var choosing: LinkInvestigation.IndexAxis?
    /// How high its controls are.
    @State private var height: CGFloat = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        LinkRows(window: window, state: state, board: board, height: height)
            .safeAreaBar(edge: .top, spacing: 0) {
                if state.controls {
                    LinkControls(window: window, state: state, board: board, pushed: pushed, choosing: $choosing)
                        .onGeometryChange(for: CGFloat.self, of: \.size.height) { height = $0 }
                        .transition(.move(edge: .top).combined(with: .opacity))
                }
            }
            // The list with them: a line comes in or goes over it.
            .animation(reduceMotion ? nil : .smooth(duration: 0.24), value: state.filters.map(\.id))
            .workspacePage()
            .navigationTitle(InsightMode.links.title).navigationBarTitleDisplayMode(.inline)
            .navigationSubtitle(state.evidenceTitle ?? "")
            .searchable(text: $state.search, prompt: phoneText("Search connections"))
            .searchToolbarBehavior(.minimize)
            .autocorrectionDisabled().textInputAutocapitalization(.never)
            .toolbar {
                DefaultToolbarItem(kind: .search, placement: .topBarTrailing)
                if state.evidenceTitle == nil { ToolbarItem(placement: .topBarTrailing) { options } }
            }
            .sheet(item: $choosing) { SubjectChooser(window: window, state: state, board: board, axis: $0).presentationDetents([.medium, .large]) }
            // Another list starts from its top, with its controls.
            .onChange(of: [AnyHashable(state.narrowing), AnyHashable(board.model.scope)]) { state.controls = true }
    }

    private var options: some View {
        Menu(phoneText("View"), systemImage: "ellipsis") {
            Picker(phoneText("Sort"), systemImage: "arrow.up.arrow.down", selection: $state.sort) {
                ForEach(LinkInvestigation.Order.allCases, id: \.self) { Text($0.label).tag($0) }
            }.pickerStyle(.menu)
            LinkCoverage(window: window, state: state, model: board.model)
            Section {
                Button(state.paused == nil ? phoneText("Pause updates") : phoneText("Back to live"), systemImage: state.paused == nil ? "pause" : "play") {
                    state.paused = state.paused == nil ? board.listing.frame : nil
                }
            }
        }
    }
}

/// Which network and how much of the past the list covers.
private struct LinkCoverage: View {
    let window: WindowModel
    let state: LinkInvestigation
    let model: FlowGroupsModel

    static func network(_ store: KernelStore) -> String {
        store.info?.network.map { store.networkName($0.id) ?? NetworkNames.label($0) } ?? phoneText("Current network")
    }

    var body: some View {
        Picker(TextTable.text(.objectKind, "network"), systemImage: "wifi", selection: Bindable(model).scope) {
            Text(Self.network(window.store)).tag(FlowGroupsModel.Scope.current)
            Text(phoneText("All networks")).tag(FlowGroupsModel.Scope.all)
        }.pickerStyle(.menu).disabled(state.paused != nil)
        Picker(phoneText("Time range"), systemImage: "clock", selection: Binding(get: { state.period }, set: { state.resetTime($0) })) {
            ForEach(LinkInvestigation.Period.allCases, id: \.self) { Text(phoneText("Last \($0.rawValue / 60) min")).tag($0) }
        }.pickerStyle(.menu).disabled(state.paused != nil)
    }
}

// MARK: - Above the list

/// Which connections, and of what; beside it what they move in all, over the column where
/// each says its own.
private struct LinkControls: View {
    let window: WindowModel
    let state: LinkInvestigation
    let board: LinkBoard
    let pushed: Bool
    @Binding var choosing: LinkInvestigation.IndexAxis?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// Which app a connection is of is only known where the kernel can tell; its own it knows.
    private var axes: [LinkInvestigation.IndexAxis] {
        let known = window.discovery.namesApps || board.namesApps || board.hasOwn || state.filters.contains { $0.id.axis == .source }
        return known ? [.source, .site, .exit] : [.site, .exit]
    }

    var body: some View {
        VStack(spacing: 8) {
            Picker(phoneText("Status"), selection: Binding(get: { state.status }, set: { state.selectStatus($0) })) {
                ForEach(InsightConnections.Show.allCases, id: \.self) { status in
                    let label = switch status {
                    case .active: phoneText("Live")
                    case .rejected: phoneText("Blocks")
                    default: status.title
                    }
                    Text(label + (board.loaded ? " \(board.totals[status] ?? 0)" : "")).tag(status)
                }
            }.pickerStyle(.segmented).labelsHidden()
            HStack(spacing: 10) {
                ScrollView(.horizontal) {
                    HStack(spacing: 7) { ForEach(axes) { chip($0) } }
                }.scrollIndicators(.hidden).scrollBounceBehavior(.basedOnSize)
                if state.evidenceTitle == nil { moving }
            }
            if let point = state.subject, !window.trail.contains(.subject(point)) {
                SubjectLine(window: window, state: state, board: board, point: point).transition(reduceMotion ? .identity : .inTurn)
            }
        }
        .padding(.horizontal, 16).padding(.top, 4).padding(.bottom, 8)
        // They stand over the list whatever is read: as the bar, they grow only so far.
        .dynamicTypeSize(...DynamicTypeSize.accessibility1)
        .sensoryFeedback(.selection, trigger: state.status)
    }

    private func chip(_ axis: LinkInvestigation.IndexAxis) -> some View {
        let point = state.filters.first { $0.id.axis == axis.axis }
        return HStack(spacing: 0) {
            Button { choosing = axis } label: {
                HStack(spacing: 5) {
                    if let point {
                        if axis != .exit { LinkIdentity(point: point, size: 17).transition(.inTurn) }
                        Text(point.title).truncationMode(.middle).frame(maxWidth: 150).fixedSize(horizontal: true, vertical: false).transition(.inTurn)
                    } else {
                        Text(axis.title).transition(.inTurn)
                        Image(systemName: "chevron.down").font(.caption2.weight(.semibold)).foregroundStyle(Theme.t3).transition(.inTurn)
                    }
                }
                .padding(.leading, 11).padding(.trailing, point == nil ? 11 : 2).frame(minHeight: 34).contentShape(Rectangle())
            }.accessibilityLabel(point.map { axis.title + " " + $0.title } ?? axis.title)
            if let point {
                Button { state.clear(axis.axis) } label: {
                    Image(systemName: "xmark").font(.caption.weight(.semibold)).padding(.horizontal, 9).frame(minHeight: 34).contentShape(Rectangle())
                }.accessibilityLabel(phoneText("Remove ") + point.title).transition(.inTurn)
            }
        }
        .buttonStyle(.plain).font(.subheadline.weight(.medium)).lineLimit(1)
        .foregroundStyle(point == nil ? Theme.t1 : Theme.accentText)
        .background(point == nil ? AnyShapeStyle(Theme.fill) : AnyShapeStyle(Theme.accent.opacity(0.16)), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    }

    @ViewBuilder private var moving: some View {
        if let paused = state.paused {
            Button { state.paused = nil } label: {
                Label(TimelineRows.clock(paused.end, seconds: true), systemImage: "pause.fill").frame(minHeight: 34).contentShape(Rectangle())
            }.buttonStyle(.plain).foregroundStyle(Theme.accentText).font(.footnote.monospacedDigit()).fixedSize().accessibilityHint(phoneText("Back to live"))
        } else if board.loaded {
            VStack(alignment: .trailing, spacing: 1) {
                RateText(up: false, rate: board.moving.down)
                RateText(up: true, rate: board.moving.up)
            }.font(.caption.weight(.medium)).fixedSize()
        }
    }
}

/// `↓ 1.4 MB/s` in its direction's color.
private struct RateText: View {
    let up: Bool
    let rate: UInt64

    var body: some View {
        Text((up ? "↑ " : "↓ ") + (rate == 0 ? "0" : Format.rate(Double(rate)))).monospacedDigit().lineLimit(1)
            .foregroundStyle(rate == 0 ? Theme.t4 : up ? Theme.upText : Theme.downText)
            .accessibilityLabel(TextTable.text(.word, up ? "side.upload" : "side.download") + " " + Format.rate(Double(rate)))
    }
}

/// How the one the list is narrowed to is doing, and the way to all that is known of it.
private struct SubjectLine: View {
    let window: WindowModel
    let state: LinkInvestigation
    let board: LinkBoard
    let point: LinkPoint

    var body: some View {
        let listing = board.listing
        let question = SubjectReport.Question(key: point.id, network: listing.model.network)
        let live = listing.live(point.id, state)
        let status = window.status(window.subjects.answer(question)?.going(by: live), live: live)
        Button { window.choose([point]) } label: {
            HStack(spacing: 8) {
                Text(point.title).fontWeight(.medium).foregroundStyle(Theme.t1).truncationMode(.middle)
                if let status { Text(status.text).foregroundStyle(ProblemMark.color(status.tone)).layoutPriority(1) }
                Spacer(minLength: 0)
                Image(systemName: "chevron.right").font(.caption.weight(.semibold)).foregroundStyle(Theme.t4)
            }.font(.subheadline).lineLimit(1).frame(minHeight: 36).contentShape(Rectangle())
        }
        .buttonStyle(.plain).accessibilityIdentifier("subject-line")
        .task(id: question) { await window.subjects.read(question) }
        .task(id: window.store.turns) { await window.subjects.turned() }
    }
}

// MARK: - The list

private struct LinkRows: View {
    let window: WindowModel
    @Bindable var state: LinkInvestigation
    let board: LinkBoard
    /// How high the controls are.
    let height: CGFloat
    @State private var position = ScrollPosition(idType: FlowRecord.self)
    @State private var travel = Travel()
    @State private var follows = true
    @State private var moving = false
    /// The rows while they are held, as they were then.
    @State private var kept: [LinkTrace]?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// How far the list was moved one way. It changes with every frame and no view shows it.
    @MainActor private final class Travel {
        var moved: CGFloat = 0
        /// How far the list is from its top.
        var down: CGFloat = 0
        var byHand = false
        /// On its way to the top by itself.
        var arriving: Task<Void, Never>?
        /// It is led there from further down, by a tap on the clock.
        var led = false
        /// How high a row is.
        var row: CGFloat = 0
        let glide = Glide()
    }

    private struct Place: Equatable {
        let y: CGFloat
        /// How far the list is from its top.
        let down: CGFloat
        let bottom: Bool
    }

    var body: some View {
        let listing = board.listing, rows = held(listing)
        ScrollView {
            LazyVStack(spacing: 0) {
                ForEach(rows) { trace in
                    LinkRow(trace: trace, order: state.sort) { window.inspect(trace, in: state) }.equatable()
                        .onGeometryChange(for: CGFloat.self, of: \.size.height) { travel.row = $0 }
                        .contextMenu { LinkActions(window: window, state: state, model: board.model, trace: trace) }
                }
                if rows.isEmpty { empty(listing) } else { end(listing) }
            }.scrollTargetLayout().background(alignment: .top) { travel.glide.handle }
        }
        .background { travel.glide.onClock(lead) }
        .scrollPosition($position, anchor: .top)
        .scrollDismissesKeyboard(.immediately)
        .onScrollPhaseChange { _, phase in
            travel.byHand = phase == .interacting || phase == .decelerating
            if phase == .interacting {
                travel.moved = 0
                travel.arriving?.cancel()
                (travel.arriving, travel.led) = (nil, false)
            }
        }
        .newest(at: .top, follows: $follows, moving: $moving)
        // New ones go in at the top. What is read, further down or under the hand, stays, with all
        // that is above and below it, until the list is at its top again.
        .onChange(of: holds) { _, held in
            if held { kept = kept ?? listing.pool.visible } else { release() }
        }
        .onChange(of: [AnyHashable(state.narrowing), AnyHashable(state.sort), AnyHashable(board.model.scope)]) {
            travel.arriving?.cancel()
            (travel.arriving, travel.led) = (nil, false)
            (kept, follows) = (nil, true)
            position.scrollTo(edge: .top)
        }
        // Back from another tab or app: at the row that was being read.
        .onChange(of: listing.pool.visible.isEmpty, initial: true) { _, empty in
            guard !empty, kept == nil, let left = state.anchor, listing.pool.visible.contains(where: { $0.id == left }) else { return }
            (kept, follows) = (listing.pool.visible, false)
            position.scrollTo(id: left, anchor: .top)
        }
        .onChange(of: position.viewID(type: FlowRecord.self)) { _, id in if !follows, let id { state.anchor = id } }
        .onChange(of: follows) { if follows { state.anchor = nil } }
        .onScrollGeometryChange(for: Place.self) { area in
            let down = area.distanceFromTop
            return Place(y: area.contentOffset.y, down: down, bottom: down >= area.verticalTravel - 1)
        } action: { old, new in scrolled(from: old, to: new) }
    }

    private var holds: Bool { moving || !follows || board.rereading }

    /// A tap on the clock leads to the newest row in one go: those that came meanwhile first go in
    /// above the ones on the page, which stay where they are.
    private func lead() {
        guard travel.down >= 1 else { return }
        travel.arriving?.cancel()
        travel.led = true
        travel.glide.stop()
        kept = board.listing.pool.visible
        travel.arriving = Task {
            defer { if !Task.isCancelled { (travel.arriving, travel.led) = (nil, false) } }
            // Laid out and drawn once with the rows above it, before it moves.
            for _ in 0..<3 { await Glide.frame() }
            guard !Task.isCancelled, !moving else { return }
            show(true)
            if !reduceMotion { await glide() }
            guard !Task.isCancelled, !moving else { return }
            position.scrollTo(edge: .top)
            follows = true
            if !board.rereading { kept = nil }
        }
    }

    /// The rows that came meanwhile go in above the ones on the page, which then move down to them.
    private func release() {
        guard !travel.led, kept != nil || !state.controls else { return }
        travel.arriving?.cancel()
        travel.arriving = Task {
            defer { if !Task.isCancelled { travel.arriving = nil } }
            if travel.down >= 1 || !state.controls { await settle() }
            guard !Task.isCancelled, !moving, travel.down < height else { return }
            let first = kept?.first?.id, rows = board.listing.pool.visible
            if state.controls, travel.down < 1, first == rows.first?.id {
                kept = nil
                return
            }
            kept = rows
            if let first, first != rows.first?.id, !reduceMotion, rows.contains(where: { $0.id == first }) {
                position.scrollTo(id: first, anchor: .top)
                // Laid out and drawn once with the rows above it, before it moves.
                for _ in 0..<3 { await Glide.frame() }
            }
            show(true)
            if !reduceMotion { await glide() }
            guard !Task.isCancelled, !moving else { return }
            position.scrollTo(edge: .top)
            if !holds { kept = nil }
        }
    }

    private func glide() async {
        // It would go back to the row it was left at whenever the page is made anew on the way.
        position = ScrollPosition(idType: FlowRecord.self)
        await travel.glide.run { !moving } more: {
            let rows = board.listing.pool.visible
            guard let first = kept?.first?.id, let came = rows.firstIndex(where: { $0.id == first }), came > 0 else { return 0 }
            kept = rows
            return CGFloat(came) * travel.row
        }
    }

    private func settle() async {
        var last: CGFloat
        repeat {
            last = travel.down
            try? await Task.sleep(for: .milliseconds(50))
        } while last != travel.down
    }

    /// The rows in their places, each as it is now.
    private func held(_ listing: LinkListing) -> [LinkTrace] {
        guard let kept else { return listing.pool.visible }
        let now = Dictionary(listing.frame.rows.map { ($0.record, $0) }, uniquingKeysWith: { first, _ in first })
        return kept.map { trace in now[trace.id].map(board.model.trace) ?? trace }
    }

    /// The controls leave after a short way down, and come back after a little up or near the top,
    /// where the list would have to move for them to come or go.
    private func scrolled(from old: Place, to new: Place) {
        travel.down = new.down
        if !state.controls, new.down < height {
            if moving { show(true) } else if travel.arriving == nil { release() }
            return
        }
        // The end bounces back up by itself.
        guard travel.byHand, !new.bottom, !old.bottom else { return travel.moved = 0 }
        let step = new.y - old.y
        travel.moved = (travel.moved > 0) == (step > 0) ? travel.moved + step : step
        if travel.moved > 28, new.down > height * 2 { show(false) } else if travel.moved < -36 { show(true) }
    }

    private func show(_ value: Bool) {
        guard state.controls != value else { return }
        withAnimation(reduceMotion ? nil : .smooth(duration: 0.24)) { state.controls = value }
    }

    /// What the list covers, where it ends.
    private func end(_ listing: LinkListing) -> some View {
        VStack(spacing: 4) {
            Text((board.model.network == nil ? phoneText("All networks") : LinkCoverage.network(window.store)) + phoneText(" · Last \(state.period.rawValue / 60) min"))
            if board.incomplete { Text(board.model.flows.unavailable ?? phoneText("Not loaded: \(board.model.flows.omitted)")).foregroundStyle(Theme.reject) }
        }
        .font(.footnote.monospacedDigit()).foregroundStyle(Theme.t3).frame(maxWidth: .infinity).padding(.vertical, 22)
        .opacity(state.evidenceTitle == nil ? 1 : 0)
    }

    private func empty(_ listing: LinkListing) -> some View {
        let flows = board.model.flows
        return Group {
            if !board.loaded && state.paused == nil {
                LateProgress()
            } else {
                VStack(spacing: 14) {
                    Text(flows.unavailable ?? (listing.restricted ? phoneText("No matching connections") : phoneText("No connections in this period")))
                        .foregroundStyle(flows.unavailable == nil ? Theme.t3 : Theme.reject)
                    if let host = LinkInvestigation.host(in: state.search) { Button(phoneText("Test ") + host) { window.examine(host) } }
                    if listing.elsewhere > 0 { Button(phoneText("All networks (\(listing.elsewhere))")) { board.model.scope = .all } }
                    if listing.restricted { Button(phoneText("Clear filters")) { state.follow([]) } }
                }
            }
        }.font(.subheadline).frame(maxWidth: .infinity).padding(.vertical, 56)
    }
}

/// Where a connection goes, how it went, and what it moves now.
private struct LinkRow: View, Equatable {
    let trace: LinkTrace
    let order: LinkInvestigation.Order
    let open: () -> Void
    @Environment(\.dynamicTypeSize) private var typeSize

    nonisolated static func == (a: Self, b: Self) -> Bool { a.trace == b.trace && a.order == b.order }

    var body: some View {
        let row = trace.row, large = typeSize.isAccessibilitySize
        let layout = large ? AnyLayout(VStackLayout(alignment: .leading, spacing: 4)) : AnyLayout(HStackLayout(spacing: 12))
        Button(action: open) {
            HStack(spacing: 11) {
                SiteIconView(flow: site, size: 28).accessibilityHidden(true)
                layout {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(trace.host.title).font(.body).foregroundStyle(Theme.t1).nameLines(typeSize)
                        HStack(spacing: 6) {
                            Circle().fill(tint).frame(width: 7, height: 7)
                                .accessibilityLabel(trace.status == .all ? phoneText("Ended") : trace.status.title)
                            Text(words(row)).nameLines(typeSize)
                        }.font(.footnote.monospacedDigit()).foregroundStyle(Theme.t3)
                    }.frame(maxWidth: .infinity, alignment: .leading)
                    figure(row, alignment: large ? .leading : .trailing).fixedSize()
                }
            }
            .padding(.vertical, 9).frame(minHeight: 58)
            .partRow(line: 39)
            .padding(.horizontal, 16).contentShape(Rectangle())
        }
        .buttonStyle(ListRowStyle()).accessibilityIdentifier("connection-row")
    }

    /// Whose icon it gets.
    private var site: String? {
        if case .site(let key) = trace.site.id, ServiceLabel.isDomain(key) { key } else { nil }
    }

    /// `tokyo-naive · 437 ms · 05:28:14`; the rule in place of the way out for one refused.
    private func words(_ row: FlowRow) -> String {
        let time = TimelineRows.clock(order == .ended ? row.endedMs ?? row.startedMs : row.startedMs, seconds: true)
        let first = trace.status == .failed ? nil : row.timing?.firstDownloadMs.map { FlowFacts.ms($0).text }
        let way = trace.status == .rejected ? trace.rule.title : trace.exit.title
        // Large, a line has room for one of them.
        if typeSize > .xLarge { return way + "\n" + time }
        return [way, first, time].compactMap { $0 }.joined(separator: " · ")
    }

    private var tint: Color {
        switch trace.status {
        case .active: Theme.ok
        case .failed: trace.trouble == nil ? Theme.t3 : Theme.danger
        case .rejected: Theme.reject
        case .all: Theme.t4
        }
    }

    @ViewBuilder private func figure(_ row: FlowRow, alignment: HorizontalAlignment) -> some View {
        switch trace.status {
        case _ where row.fellBack: Text(row.fallback).font(.subheadline.monospacedDigit()).foregroundStyle(Theme.t3)
        case .rejected: Text(phoneText("Blocked")).font(.subheadline).foregroundStyle(Theme.reject)
        case .failed: Text(FlowFacts.failureWords(row, direct: trace.direct) + (row.count > 1 ? " \(row.times)" : "")).font(.subheadline.monospacedDigit()).foregroundStyle(trace.trouble == nil ? Theme.t2 : Theme.danger)
        case _ where order == .bytes:
            Text(Format.bytes(Double(row.downloaded &+ row.uploaded))).font(.subheadline.monospacedDigit()).foregroundStyle(Theme.t2)
        case .active:
            // Only what moves is written out; one that rests leaves a faint mark. Under the words,
            // in large type, both stay: the rows below would move with each that comes or goes.
            if typeSize.isAccessibilitySize {
                VStack(alignment: alignment, spacing: 2) { rate(false, row.downRate); rate(true, row.upRate) }.font(.subheadline)
            } else if row.downRate == 0, row.upRate == 0 {
                Text("0").font(.footnote.monospacedDigit()).foregroundStyle(Theme.t4)
            } else {
                VStack(alignment: alignment, spacing: 2) {
                    if row.downRate > 0 { rate(false, row.downRate) }
                    if row.upRate > 0 { rate(true, row.upRate) }
                }.font(.subheadline)
            }
        case .all: EmptyView()
        }
    }

    private func rate(_ up: Bool, _ value: UInt64) -> some View {
        RateText(up: up, rate: value).fontWeight(value >= 1 << 20 ? .semibold : .regular)
    }
}

// MARK: - Choosing

/// The apps, sites or outbounds of the connections listed. One tap narrows the list to it.
private struct SubjectChooser: View {
    let window: WindowModel
    let state: LinkInvestigation
    let board: LinkBoard
    let axis: LinkInvestigation.IndexAxis
    @State private var query = ""
    @State private var held: [LinkPool.Group]?
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        // As they were when the sheet opened, so that nothing moves under the finger.
        let all = held ?? board.groups.filter { $0.id.axis == axis.axis }
        let query = query.trimmingCharacters(in: .whitespaces)
        let rows = query.isEmpty ? all : all.filter { $0.point.title.localizedCaseInsensitiveContains(query) }
        NavigationStack {
            List {
                let watches = window.links.watches
                if !watches.isEmpty, query.isEmpty {
                    Section(phoneText("Pinned")) {
                        ForEach(watches) { watch in
                            row(watch.title, watch.points.count == 1 ? watch.points[0] : nil, count: board.counts[watch.id] ?? 0,
                                on: Set(watch.id) == Set(state.current.id)) { state.follow(watch.points) }
                        }.onDelete { for i in $0 { window.links.toggleWatch(watches[i].points) } }
                    }
                }
                Section {
                    if query.isEmpty {
                        row(phoneText("All"), nil, count: board.loaded ? all.reduce(0) { $0 + $1.count } : nil, on: !state.filters.contains { $0.id.axis == axis.axis }) { state.clear(axis.axis) }
                    }
                    ForEach(rows) { group in
                        let on = state.filters.contains { $0.id == group.id }
                        row(group.point.title, group.point, count: group.count, group: group, on: on) { if !on { state.toggle(group.point) } }
                            .swipeActions(edge: .trailing) { LinkPinButton(state: window.links, points: [group.point]).tint(Theme.accent) }
                    }
                }
            }
            .listStyle(.plain)
            .overlay { if rows.isEmpty, !query.isEmpty { ContentUnavailableView.search(text: query) } }
            .navigationTitle(axis.title).navigationBarTitleDisplayMode(.inline)
            .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: phoneText("Search: ") + axis.title)
            .autocorrectionDisabled().textInputAutocapitalization(.never)
            .toolbar { SheetDone() }
        }
        .onAppear { state.axis = axis }
        .onChange(of: board.groups.first?.id.axis == axis.axis, initial: true) { _, ready in
            if ready, held == nil { held = board.groups }
        }
    }

    private func row(_ title: String, _ point: LinkPoint?, count: Int?, group: LinkPool.Group? = nil, on: Bool,
                     choose: @escaping () -> Void) -> some View {
        Button {
            choose()
            dismiss()
        } label: {
            HStack(spacing: 11) {
                if let point { LinkIdentity(point: point, size: 26) }
                else { Image(systemName: "list.bullet").foregroundStyle(Theme.t2).frame(width: 26, height: 26).accessibilityHidden(true) }
                Text(title).foregroundStyle(on ? Theme.accentText : Theme.t1).truncationMode(.middle)
                Spacer(minLength: 0)
                if let trouble = group?.trouble {
                    ConditionMark(trouble, store: window.store)
                } else if let group, !group.troubled.isEmpty, state.status != .failed {
                    TroubledCount(hosts: group.troubled).font(.subheadline)
                }
                if let count { Text(String(count)).font(.subheadline).foregroundStyle(Theme.t3) }
                if on { Image(systemName: "checkmark").font(.subheadline.weight(.semibold)).foregroundStyle(Theme.accentText) }
            }.monospacedDigit().lineLimit(1).contentShape(Rectangle())
        }
        .buttonStyle(.plain).accessibilityIdentifier("chooser-row").accessibilityAddTraits(on ? .isSelected : [])
    }
}

/// What can be done to one connection, in its row's menu and on its page.
struct LinkActions: View {
    let window: WindowModel
    let state: LinkInvestigation
    let model: FlowGroupsModel
    let trace: LinkTrace

    var body: some View {
        let row = trace.row
        Menu(phoneText("Show related connections only"), systemImage: "line.3.horizontal.decrease") {
            ForEach(Array(trace.path.dropFirst().enumerated()), id: \.offset) { _, point in
                Button { window.narrow(state, to: point) } label: { Label(menu: point.title, LinkIdentity.glyph(point)) }
            }
        }
        if let target = row.targetAddress {
            Button(phoneText("Copy destination"), systemImage: "doc.on.doc") { copy([target]) }
            if row.kind != .rejected && !model.flows.store.followed {
                Button(phoneText("Change route…"), systemImage: "arrow.triangle.branch") { model.flows.beginReroute(row) }
            }
        }
        if state.paused == nil && row.kind == .active {
            Button(phoneText("Close connection"), systemImage: "xmark.circle", role: .destructive) { model.flows.close([row]) }
        }
    }
}
