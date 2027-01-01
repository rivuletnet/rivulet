import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// The kernel's log as events, as on the Mac: a sentence per line with what it names, the
/// same event in a row folded into one, 原文 for the kernel's own lines, and an index of
/// the errors and warnings below. A line opens in a sheet with its kernel lines and
/// fields. At the bottom the page follows new lines; scrolled up, or paused, it stays, with
/// a way back to the newest. Read only while the page is shown.
struct LogsView: View {
    let app: AppModel

    var body: some View {
        Group {
            if let model = app.window.keptLogs {
                LogsList(app: app, model: model, window: app.window)
                    .keepsSearch(Bindable(model).search, in: app.keptSearch(.logs))
            } else {
                LateProgress().frame(maxWidth: .infinity, maxHeight: .infinity).workspacePage(.toolbar)
            }
        }
        .navigationTitle(phoneText("Logs"))
        .navigationBarTitleDisplayMode(.inline)
    }
}

private struct LogsList: View {
    let app: AppModel
    @Bindable var model: LogsModel
    let window: WindowModel
    @State private var place = Place()
    /// The line whose kernel lines show in the sheet.
    @State private var opened: RivuletKit.LogLine?
    /// The line the index or the context went to.
    @State private var selected: UInt64?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let matching = model.matching
        let lines = model.raw ? matching.map { RivuletKit.LogLine(entries: [$0.0], event: $0.1) } : RivuletKit.LogLine.fold(matching)
        let rows = LogRow.rows(lines)
        ZStack {
            if model.loaded || !rows.isEmpty {
                placed(list(rows), lines).id(ObjectIdentifier(place)).transition(.identity)
            } else {
                LateProgress().frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
            .workspacePage(.toolbar)
            .overlay { if rows.isEmpty, model.loaded { empty } }
            .safeAreaInset(edge: .bottom, spacing: 0) {
                if !rows.isEmpty {
                    let navigator = LogNavigator(index: LogIndex(lines), total: matching.count, selected: selected) { locate($0.id) }
                    // Long severity labels must never widen the log lines above the index.
                    ViewThatFits(in: .horizontal) {
                        navigator
                        // Keep the timestamp above the graph visible while scrubbing.
                        ScrollView(.horizontal) { navigator.padding(.top, 28) }
                            .padding(.top, -28)
                            .scrollIndicatorsFlash(onAppear: true)
                    }
                        .padding(.horizontal, 16).padding(.vertical, 2)
                        .workspaceGlass(Capsule())
                        // Over the lines: it comes and goes without moving them.
                        .overlay(alignment: .top) {
                            ZStack { if model.paused || !model.follow { newest } }.fixedSize().frame(height: 0, alignment: .bottom).offset(y: -10)
                                .animation(reduceMotion ? nil : .snappy(duration: 0.2), value: model.paused || !model.follow)
                        }
                        .padding(.horizontal, 16).padding(.bottom, 8)
                }
            }
            .onChange(of: model.search) { filtered() }
            .onChange(of: model.kinds) { filtered() }
            .onChange(of: model.least) { filtered() }
            .task(id: model.contextSequence) {
                // The filtered and unfiltered layouts can share the same target ID.
                // Let the list install the new rows before resolving its position.
                guard model.paused, let sequence = model.contextSequence ?? selected else { return }
                await Task.yield()
                guard !Task.isCancelled else { return }
                if let line = lines.first(where: { $0.entries.contains { $0.seq == sequence } }) { locate(line.id) }
                else { selected = nil }
            }
            .pageSearch($model.search, prompt: app.offline ? phoneText("Search previous session logs") : phoneText("Search logs"), pushed: true, when: model.contextSequence == nil)
            .toolbar {
                ToolbarItem(placement: .principal) {
                    Picker(phoneText("View"), selection: $model.raw) {
                        Text(phoneText("Events")).tag(false)
                        Text(phoneText("Raw")).tag(true)
                    }
                    .pickerStyle(.segmented).fixedSize()
                }
                if model.contextSequence == nil {
                    ToolbarItem(placement: .topBarTrailing) { LogFilterMenu(model: model) }
                } else {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button(phoneText("Back to filters"), systemImage: "arrow.uturn.backward") { model.returnToFilter() }
                    }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Menu(phoneText("More"), systemImage: "ellipsis") {
                        Button(model.paused ? phoneText("Resume") : phoneText("Pause"), systemImage: model.paused ? "play" : "pause") {
                            if model.paused { latest() } else { model.pause() }
                        }
                        .disabled(!model.paused && model.displayed.isEmpty)
                        Button(phoneText("Copy these logs"), systemImage: "doc.on.doc") { copy([RivuletKit.LogLine.rawText(matching.map(\.0))]) }
                    }
                }
            }
            .sheet(item: $opened) { line in
                LogLineSheet(line: line, context: narrowed ? { model.showContext(around: line.id) } : nil)
            }
            .task(id: rows.count) { await openForScreenshot(lines) }
    }

    /// Where one list of the lines is scrolled to. The newest ones, from far away, take its place as
    /// another list: how high all those between are is not known until they are made.
    @MainActor @Observable
    fileprivate final class Place {
        var position = ScrollPosition(idType: String.self)
        /// A hand is on the list, or it still runs from one.
        var moving = false
        /// The first line on the page, and where it stands.
        @ObservationIgnored var first: (line: UInt64, at: UnitPoint)?
        /// The one the lines were last given other heights at, by 原文 or another width, while
        /// nothing has moved the list since: with the old heights again, they are where they were.
        @ObservationIgnored var kept: (line: UInt64, at: UnitPoint)?
        /// How wide the page is that `first` is of; nil until that is seen again after a change.
        @ObservationIgnored var width: CGFloat?
        /// On its way to a line, which is not being moved.
        @ObservationIgnored var led = false
        @ObservationIgnored let glide = Glide()
    }

    private var position: ScrollPosition {
        get { place.position }
        nonmutating set { place.position = newValue }
    }
    private var moving: Bool { place.moving }

    /// Keeps the list where it is read, or at the newest line.
    private func placed(_ list: some View, _ lines: [RivuletKit.LogLine]) -> some View {
        list
            .onChange(of: lines.last?.last.seq) { if follows { position.scrollTo(edge: .bottom) } }
            // What came under the hand.
            .onChange(of: moving) { if follows { withAnimation(reduceMotion ? nil : .snappy) { position.scrollTo(edge: .bottom) } } }
            // The first lines arrive after the page shows: open at the newest.
            .onChange(of: lines.isEmpty, initial: true) { _, empty in
                guard !empty, !model.paused else { return }
                // Back from another tab or app: at the line that was being read.
                if let left = app.leftLog, let line = lines.first(where: { $0.entries.contains(left.entry) }) {
                    model.follow = false
                    return go(to: line.id, left.at)
                }
                model.follow = true
                Task { position.scrollTo(edge: .bottom) }
            }
            .onChange(of: model.raw) { _, _ in
                // The same line, whose row is of another height now.
                if let selected, let line = lines.first(where: { $0.last.seq >= selected }) { go(to: line.id, .center) }
                else if follows || !stay(lines) { latest() }
            }
            // Earlier ones came above: what is read stays where it is.
            .onChange(of: model.displayed.first?.seq) { old, new in
                if model.paused, let old, let new, new < old { stay(lines) }
            }
            .onChange(of: model.follow && !model.paused) { _, follows in if follows { app.leftLog = nil } }
            // Turned, or in a window of another size, the lines are of other heights.
            .onGeometryChange(for: CGFloat.self, of: \.size.width) { _ in
                if !follows, !moving { stay(lines) }
                place.width = nil
            }
    }

    /// Whether some lines are left out, so a line has a context to go to.
    private var narrowed: Bool { model.contextSequence == nil && (model.filtered || !model.search.isEmpty) }

    @ViewBuilder private var empty: some View {
        if app.offline, model.displayed.isEmpty {
            OfflineNote(app: app, page: .logs)
        } else if model.search.isEmpty && !model.filtered {
            ContentUnavailableView(phoneText("No logs"), object: .log)
        } else {
            ContentUnavailableView {
                Label(phoneText("No matching logs"), systemImage: "magnifyingglass")
            } actions: {
                Button(phoneText("Clear filters")) { model.clearFilter() }
            }
        }
    }

    private var newest: some View {
        Button(action: latest) {
            HStack(spacing: 6) {
                Image(systemName: "arrow.down")
                Text(phoneText("Latest"))
                if model.arrivals > 0 {
                    Text(model.arrivals >= 1000 ? "999+" : "+\(model.arrivals)").monospacedDigit()
                        .accessibilityLabel(phoneText("\(model.arrivals) new log entries"))
                }
            }
            .font(.subheadline.weight(.medium))
        }
        .buttonStyle(.glass)
        // Never see-through: its words would run into those of the lines under it.
        .transition(.asymmetric(insertion: .scale(scale: 0.01, anchor: .bottom),
                                removal: .scale(scale: 0.01, anchor: .bottom).animation(reduceMotion ? nil : .easeIn(duration: 0.16))))
    }

    private func list(_ rows: [LogRow]) -> some View {
        @Bindable var place = place
        let oldest = rows.lazy.compactMap { LogRow.line(id: $0.id) }.first
        return ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                if model.hasEarlier {
                    Button(model.loadingEarlier ? phoneText("Loading…") : phoneText("Earlier entries")) {
                        model.pause()
                        model.loadEarlier()
                    }
                    .font(.subheadline)
                    .disabled(model.loadingEarlier)
                    .padding(.horizontal, 16).padding(.vertical, 8)
                }
                ForEach(rows) { row in
                    switch row {
                    case .day(let d):
                        DayHeading(day: d)
                    case .line(let l):
                        Group {
                            if model.raw {
                                RawLogLine(entry: l.last).contentShape(Rectangle()).onTapGesture { opened = l }
                            } else {
                                LogLineRow(line: l, expanded: false, open: window.openLog, networkName: networkName) { opened = l }
                            }
                        }
                        .onGeometryChange(for: Stand?.self) { Stand($0, oldest: l.id == oldest) } action: { stands(l, $0) }
                        .background {
                            if l.id == selected {
                                let tint = LogTint.of(l.level) ?? Theme.accent
                                Rectangle().fill(tint.opacity(0.09))
                                    .overlay(alignment: .leading) { Rectangle().fill(tint).frame(width: 3) }
                            }
                        }
                    }
                }
            }
            .scrollTargetLayout()
            .padding(.vertical, 6)
            .background(alignment: .top) { place.glide.handle }
        }
        .scrollPosition($place.position, anchor: .top)
        // Opens at the newest; a short list still starts at the top.
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .defaultScrollAnchor(follows ? .bottom : .top, for: .sizeChanges)
        .defaultScrollAnchor(.top, for: .alignment)
        .newest(at: .bottom, follows: Binding(get: { model.follow }, set: { if !model.paused { model.follow = $0 } }), moving: $place.moving)
        // A filter can leave the position past the end of the fewer lines, where nothing
        // shows: `filtered` may have scrolled before they were laid out.
        .onScrollGeometryChange(for: Bool.self) { g in
            g.contentSize.height > 0 && g.contentOffset.y + g.contentInsets.top >= g.contentSize.height
        } action: { _, past in
            if past && !moving { position.scrollTo(edge: .bottom) }
        }
    }

    /// The page may move the list to the newest line.
    private var follows: Bool { !model.paused && model.follow && !moving }

    private func locate(_ id: UInt64) {
        model.pause()
        selected = id
        go(to: id, .center)
    }

    /// Where a line stands if it is the first on the page: the way to earlier ones may be above it.
    private struct Stand: Equatable {
        /// The anchor that leads it there again.
        let at: UnitPoint
        /// How wide the page is.
        let width: CGFloat

        init?(_ row: GeometryProxy, oldest: Bool) {
            let frame = row.frame(in: .scrollView), page = row.bounds(of: .scrollView)?.size ?? .zero
            guard frame.maxY > 0, frame.minY <= 0 || oldest && frame.minY < page.height, page.height > frame.height else { return nil }
            (at, width) = (UnitPoint(x: 0, y: frame.minY / (page.height - frame.height)), page.width)
        }
    }

    private func stands(_ line: RivuletKit.LogLine, _ stand: Stand?) {
        // Of another width it is not where it was being read, but where the new heights put it.
        guard let stand, place.width == nil || place.width == stand.width else { return }
        (place.first, place.width) = ((line.id, stand.at), stand.width)
        if !place.led { place.kept = nil }
        if model.paused || !model.follow { app.leftLog = (line.last, stand.at) }
    }

    /// Leaves what is read where it is, whatever became of the lines around it.
    @discardableResult
    private func stay(_ lines: [RivuletKit.LogLine]) -> Bool {
        guard let read = place.kept ?? place.first, let line = lines.first(where: { $0.last.seq >= read.line }) else { return false }
        go(to: line.id, read.at)
        place.kept = read
        return true
    }

    /// To a line. Those between are only guessed at until they are made, so it is aimed at again.
    private func go(to id: UInt64, _ anchor: UnitPoint) {
        (place.kept, place.led) = (nil, true)
        position.scrollTo(id: LogRow.id(line: id), anchor: anchor)
        Task {
            defer { place.led = false }
            for _ in 0..<2 {
                // Made by then, however long that took.
                for _ in 0..<2 { await Glide.frame() }
                guard !moving, !follows else { return }
                position.scrollTo(id: LogRow.id(line: id), anchor: anchor)
            }
        }
    }

    /// Other lines, often fewer: the old position can lie outside them.
    private func filtered() {
        selected = nil
        if !model.paused { model.follow = true }
        Task { position.scrollTo(edge: .bottom) }
    }

    private func latest() {
        let near = place.glide.isNearBottom && !model.paused
        model.resume()
        selected = nil
        if near { withAnimation(reduceMotion ? nil : .smooth(duration: 0.4)) { position.scrollTo(edge: .bottom) } }
        else {
            // Another list opens at the line that was left, if one was.
            app.leftLog = nil
            place = Place()
        }
    }

    private func networkName(_ id: String) -> String? {
        window.store.info?.network.flatMap { $0.id == id ? $0.name : nil }
    }

    /// `-openLog <n>`: the n-th line from the newest opens; `-logErrors YES`: the index
    /// goes to the last error (Debug builds only).
    private func openForScreenshot(_ lines: [RivuletKit.LogLine]) async {
        if Screenshot.value("logErrors") == "YES", selected == nil, let mark = LogIndex(lines).previous(.error, before: nil) {
            // The page first settles at the newest line.
            try? await Task.sleep(for: .seconds(1))
            if !Task.isCancelled { locate(mark.id) }
        }
        guard opened == nil, let n = Screenshot.openLog, lines.count >= n else { return }
        opened = lines[lines.count - n]
    }
}

/// An opened line: its kernel lines and fields.
private struct LogLineSheet: View {
    let line: RivuletKit.LogLine
    /// Shows the line among the ones the filter leaves out.
    let context: (() -> Void)?
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ScrollView {
                LogLineDetail(line: line).padding(16)
            }
            .navigationTitle(line.event.kind.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if let context {
                    ToolbarItem(placement: .topBarLeading) {
                        Button(phoneText("Context")) {
                            dismiss()
                            context()
                        }
                    }
                }
                ToolbarItem(placement: .confirmationAction) { Button(phoneText("Done")) { dismiss() } }
            }
        }
        .presentationDetents([.medium, .large])
    }
}
