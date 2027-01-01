import RivuletControl
import RivuletKit
import SwiftUI

/// The kernel's log as events: a sentence per line with what it names, the same event in a
/// row folded into one, a line opened to the kernel's own lines and fields. The raw view
/// shows the kernel's lines as they are, for pasting. At the bottom the page follows new
/// lines; scrolled up it stays, with a way back to the newest.
struct LogsPage: View {
    @Bindable var model: LogsModel
    /// Opens what a line names: a node, a service, a rule set, a device.
    var open: (LogEvent.Link) -> Void = { _ in }
    /// A network's name, from its identifier, where the window knows it.
    var networkName: (String) -> String? = { _ in nil }

    @State private var position = ScrollPosition(edge: .bottom)
    @State private var selected: UInt64?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let matching = model.matching
        let lines = model.raw ? matching.map { LogLine(entries: [$0.0], event: $0.1) } : LogLine.fold(matching)
        let rows = LogRow.rows(lines)
        VStack(spacing: 0) {
            bar
            list(rows)
                .background(Theme.raised)
                .overlay {
                    if rows.isEmpty, model.loaded {
                        if model.search.isEmpty && !model.filtered {
                            ContentUnavailableView(L("没有日志"), object: .log)
                        } else {
                            ContentUnavailableView {
                                Label(L("没有匹配的日志"), systemImage: "magnifyingglass")
                            } actions: {
                                Button(L("清除筛选")) { model.clearFilter() }
                            }
                        }
                    }
                }
                .overlay(alignment: .bottom) {
                    if !model.paused && !model.follow && !rows.isEmpty {
                        Button {
                            model.follow = true
                            withAnimation(reduceMotion ? nil : .snappy) { position.scrollTo(edge: .bottom) }
                        } label: {
                            Label(L("最新"), systemImage: "arrow.down").font(.system(size: 12, weight: .medium))
                        }
                        .buttonStyle(.glass)
                        .padding(.bottom, 14)
                        .transition(.opacity.combined(with: .move(edge: .bottom)))
                    }
                }
                .animation(reduceMotion ? nil : .snappy(duration: 0.2), value: model.follow)
                .onChange(of: lines.last?.last.seq) { _, _ in
                    if !model.paused && model.follow { position.scrollTo(edge: .bottom) }
                }
                .onChange(of: model.raw) { _, _ in
                    if let selected, let line = lines.first(where: { $0.entries.contains { $0.seq == selected } }) {
                        locate(line.id)
                    } else if !model.paused { latest() }
                }
                .onChange(of: model.paused) { _, paused in
                    if !paused { selected = nil }
                }
                .task(id: model.contextSequence) {
                    // The filtered and unfiltered layouts can share the same target ID.
                    // Let the list install the new rows before resolving its position.
                    guard model.paused, let sequence = model.contextSequence ?? selected else { return }
                    await Task.yield()
                    guard !Task.isCancelled else { return }
                    if let anchor = lines.first(where: { $0.entries.contains { $0.seq == sequence } }) {
                        locate(anchor.id)
                    } else { selected = nil }
                }
                .onChange(of: model.search) { selected = nil }
                .onChange(of: model.kinds) { selected = nil }
                .onChange(of: model.least) { selected = nil }
            Divider()
            LogNavigator(index: LogIndex(lines), total: matching.count, selected: selected) { locate($0.id) }
                .opacity(model.loaded ? 1 : 0)
        }
    }

    private func list(_ rows: [LogRow]) -> some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                if model.hasEarlier {
                    Button(model.loadingEarlier ? L("读取中…") : L("更早的日志")) {
                        model.pause()
                        model.loadEarlier()
                    }
                    .buttonStyle(.link)
                    .font(.system(size: 12))
                    .disabled(model.loadingEarlier)
                    .padding(.horizontal, 16).padding(.vertical, 8)
                }
                ForEach(rows) { row in
                    switch row {
                    case .day(let d):
                        DayHeading(day: d)
                    case .line(let l):
                        HStack(alignment: .top, spacing: 0) {
                            if model.raw {
                                RawLogLine(entry: l.last)
                            } else {
                                LogLineRow(
                                    line: l, expanded: model.expanded.contains(l.id), open: open, networkName: networkName
                                ) {
                                    if model.expanded.contains(l.id) { model.expanded.remove(l.id) } else { model.expanded.insert(l.id) }
                                }
                            }
                            if model.contextSequence == nil && (model.filtered || !model.search.isEmpty) {
                                Button(L("上下文")) { model.showContext(around: l.id) }
                                    .font(.system(size: 12)).buttonStyle(OverviewButtonStyle())
                                    .foregroundStyle(Theme.accentText)
                                    .padding(.top, model.raw ? 1 : 5).padding(.trailing, 18)
                                    .help(L("在完整日志中定位这一条"))
                            }
                        }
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
        }
        .scrollPosition($position)
        // Opens at the newest; a short list still starts at the top.
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .defaultScrollAnchor(.bottom, for: .sizeChanges)
        .defaultScrollAnchor(.top, for: .alignment)
        // Following while at the bottom; scrolled up, it stays where it is.
        .onScrollGeometryChange(for: Bool.self) { g in
            g.contentOffset.y + g.containerSize.height >= g.contentSize.height - 24
        } action: { _, atBottom in
            if !model.paused && model.follow != atBottom { model.follow = atBottom }
        }
        .contextMenu {
            Button(L("拷贝这些日志")) { copy([LogLine.rawText(model.matching.map(\.0))]) }
        }
    }

    private func locate(_ id: UInt64) {
        model.pause()
        selected = id
        position.scrollTo(id: LogRow.id(line: id), anchor: .center)
    }

    private func latest() {
        model.resume()
        selected = nil
        position.scrollTo(edge: .bottom)
    }

    private var bar: some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                WorkspaceSegments(title: L("显示"), options: [false, true], selection: $model.raw) { raw, _ in
                    Text(raw ? L("原文") : L("事件")).frame(width: 54, height: 28)
                }
                Spacer(minLength: 0)
                HStack(spacing: 7) {
                    if model.contextSequence == nil {
                        SearchField(text: $model.search, prompt: L("搜索日志"), findShortcut: true, inGlassBar: true)
                            .frame(minWidth: 110, maxWidth: 235)
                        LogFilterMenu(model: model)
                    } else {
                        Button { model.returnToFilter() } label: {
                            Label(L("返回筛选"), systemImage: "arrow.uturn.backward").padding(.horizontal, 8).frame(height: 28)
                        }
                        .buttonStyle(OverviewButtonStyle(horizontalInset: 0)).foregroundStyle(Theme.accentText)
                        .keyboardShortcut(.cancelAction)
                    }
                    Divider().frame(height: 16)
                    Button {
                        if model.paused { latest() } else { model.pause() }
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: model.paused ? "play.fill" : "pause.fill").font(.system(size: 11))
                            Text(model.paused ? L("继续") : L("暂停"))
                            if model.paused { LogArrivals(model: model) }
                        }
                        .font(.system(size: 12.5, weight: .medium))
                        .foregroundStyle(model.paused ? Theme.accentText : Theme.t2)
                        .padding(.horizontal, 6).frame(minWidth: 52, minHeight: 28).fixedSize().contentShape(Rectangle())
                    }
                    .buttonStyle(OverviewButtonStyle(presented: model.paused, horizontalInset: 0))
                    .disabled(!model.paused && model.displayed.isEmpty)
                    .help(model.paused ? L("返回最新日志") : L("暂停显示，继续记录"))
                }
                .workspaceControlBar()
            }
            .padding(.horizontal, 18).padding(.vertical, 9)
            Divider()
        }
    }
}

/// Observe the count separately so a paused list doesn't refold on every batch.
private struct LogArrivals: View {
    let model: LogsModel

    var body: some View {
        if model.arrivals > 0 {
            Text(model.arrivals >= 1000 ? "999+" : "+\(model.arrivals)")
                .font(.system(size: 11).monospacedDigit())
                .accessibilityLabel(L("新增日志 %@ 条", model.arrivals))
        }
    }
}
