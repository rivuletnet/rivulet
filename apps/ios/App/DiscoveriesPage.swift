import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// The traffic over time, large, with the stretches that had a problem. Below it the
/// problems and what moved the most, or what one bar is made of.
struct DiscoveriesPage: View {
    let window: WindowModel
    let report: DiscoveryReport
    /// A time in the chosen bar: the bars move on, the time stays.
    @State private var picked: UInt64?
    @State private var reporting = Screenshot.openObject == "report"

    private var bar: InsightBar? {
        picked.flatMap { at in report.overview?.bars.first { $0.startMs <= at && at < $0.startMs + $0.durationMs } }
    }

    var body: some View {
        let bar = bar, look = DayPlot.Look(report, picked: bar != nil)
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                DayHeader(report: report, bar: bar, look: look, picked: $picked)
                DayPicker(window: window, report: report, bar: bar, picked: $picked).frame(height: 206).padding(.top, 6)
                    .animation(.smooth(duration: 0.24), value: look)
                ZStack { DayAxis(report: report).id(look.bar).transition(.inTurn) }
                ZStack(alignment: .topLeading) {
                    if let bar { BarParts(window: window, report: report, bar: bar).transition(.inTurn) }
                    else { DayParts(window: window, report: report).transition(.inTurn) }
                }
            }
            .padding(.horizontal, 20).padding(.top, 10).padding(.bottom, 28)
            .frame(maxWidth: 820).frame(maxWidth: .infinity)
        }
        .defaultScrollAnchor(Screenshot.atBottom("insight") ? .bottom : nil)
        .workspacePage()
        .toolbar { ToolbarItem(placement: .topBarTrailing) { options } }
        .task(id: report.question) { await report.refresh(showing: true) }
        .onChange(of: [AnyHashable(report.span), AnyHashable(report.network)]) { picked = nil }
        .task(id: report.overview?.bars.count) {
            // `-insightBar <n>`, counting from the latest, for screenshots.
            guard let n = Screenshot.value("insightBar").flatMap(Int.init), picked == nil, let bars = report.overview?.bars, bars.count >= n else { return }
            picked = bars[bars.count - n].startMs
        }
        .sheet(isPresented: $reporting) {
            NavigationStack {
                StatisticsReport(store: window.store).workspacePage()
                    .navigationTitle(phoneText("Diagnostic report")).navigationBarTitleDisplayMode(.inline).toolbar { SheetDone() }
            }
        }
    }

    private var options: some View {
        let store = window.store
        let current = store.info?.network?.id
        let others = store.networks.keys.filter { $0 != current }.sorted { (store.networkName($0) ?? $0) < (store.networkName($1) ?? $1) }
        return Menu(phoneText("View"), systemImage: "ellipsis") {
            Picker(TextTable.text(.objectKind, "network"), systemImage: "wifi", selection: Bindable(report).network) {
                Text(phoneText("All networks")).tag(String?.none)
                ForEach([current].compactMap { $0 } + others, id: \.self) { id in Text(store.networkName(id) ?? id).tag(String?.some(id)) }
            }.pickerStyle(.inline)
            Button(phoneText("Diagnostic report"), systemImage: "doc.text.magnifyingglass") { reporting = true }
        }
    }
}

/// How much moved, and over what: the whole span, or the one bar chosen, which a tap gives up.
private struct DayHeader: View {
    let report: DiscoveryReport
    let bar: InsightBar?
    let look: DayPlot.Look
    @Binding var picked: UInt64?

    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        // One arrangement for each size of text, whatever is chosen: the chart below must not
        // move from under the finger on it.
        if typeSize <= .xLarge {
            HStack(alignment: .top, spacing: 12) {
                HStack(alignment: .top, spacing: 18) { figures }.layoutPriority(1)
                Spacer(minLength: 0)
                span
            }
        } else {
            VStack(alignment: .leading, spacing: 12) {
                span.frame(minHeight: 48)
                let columns = typeSize.isAccessibilitySize
                    ? AnyLayout(VStackLayout(alignment: .leading, spacing: 8)) : AnyLayout(HStackLayout(alignment: .top, spacing: 24))
                columns { figures }
            }
        }
    }

    @ViewBuilder private var figures: some View {
        // One bar after another, under a finger, shows at once.
        Group {
            BigBytes(up: false, bytes: bar?.downloadedBytes ?? report.overview?.downloadedBytes)
            BigBytes(up: true, bytes: bar?.uploadedBytes ?? report.overview?.uploadedBytes)
        }.animation(reduceMotion ? nil : .snappy, value: look)
    }

    /// One or the other, in the same corner.
    private var span: some View {
        ZStack(alignment: typeSize <= .xLarge ? .topTrailing : .topLeading) {
            if let bar {
                Button { picked = nil } label: {
                    HStack(spacing: 6) {
                        Text(Self.time(bar)).monospacedDigit().minimumScaleFactor(0.75)
                        Image(systemName: "xmark").font(.caption2.weight(.bold))
                    }.font(.footnote.weight(.semibold)).lineLimit(1).padding(.horizontal, 12).frame(minHeight: 36).contentShape(Capsule())
                }
                .buttonStyle(.plain).foregroundStyle(Theme.onAccent)
                .glassEffect(.regular.tint(Theme.accent).interactive(), in: Capsule())
                .accessibilityLabel(phoneText("Deselect ") + Self.time(bar)).accessibilityIdentifier("chosen-bar")
                .transition(.inTurn)
            } else {
                WorkspaceSegments(title: phoneText("Time range"), options: DiscoveryReport.Span.allCases,
                                  selection: Binding(get: { report.span }, set: { report.choose($0) })) { span, active in
                    Text(span.title).font(.system(size: 14, weight: active ? .semibold : .medium)).padding(.horizontal, 10).frame(minHeight: 30)
                }.sensoryFeedback(.selection, trigger: report.span).transition(.inTurn)
            }
        }
    }

    /// `21:00–21:30`, with its day when that is not today's: `昨天`, `20日`.
    static func time(_ bar: InsightBar) -> String {
        let start = Date(timeIntervalSince1970: Double(bar.startMs) / 1000), calendar = Calendar.current
        let day: String
        if calendar.isDateInToday(start) { day = "" }
        else if calendar.isDateInYesterday(start) { day = phoneText("Yesterday") + " " }
        else {
            let style: Date.FormatStyle = PhoneLanguage.current == .zh ? .dateTime.day() : .dateTime.month(.abbreviated).day()
            day = start.formatted(style.locale(PhoneLanguage.locale)) + " "
        }
        return day + TimelineRows.clock(bar.startMs, seconds: false) + "–" + TimelineRows.clock(bar.startMs + bar.durationMs, seconds: false)
    }
}

/// A tap chooses a bar, a finger that rests and moves goes through them, each with a click.
private struct DayPicker: View {
    let window: WindowModel
    let report: DiscoveryReport
    let bar: InsightBar?
    @Binding var picked: UInt64?

    var body: some View {
        GeometryReader { area in
            let bars = report.overview?.bars ?? [], layout = DayPlot.Layout(bars, area.size)
            DayPlot(window: window, report: report, opened: bar?.startMs, picking: true) { window.show($0) }
                .contentShape(Rectangle())
                .onTapGesture { at in
                    guard let i = layout.index(at.x) else { return }
                    picked = bars[i].startMs == bar?.startMs ? nil : bars[i].startMs
                }
                .readsUnderPointer { at in
                    // It stays chosen when the finger lifts.
                    if let at, let i = layout.index(at.x.clamped(0, max(0, area.size.width - 1))) { picked = bars[i].startMs }
                }
                .accessibilityElement(children: .contain)
        }
        .sensoryFeedback(.selection, trigger: bar?.startMs)
        .accessibilityIdentifier("day-plot")
    }
}

/// Which outbounds carried a bar, and the problems that fell into it.
private struct BarParts: View {
    let window: WindowModel
    let report: DiscoveryReport
    let bar: InsightBar
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let ways = bar.outbounds ?? [], problems = report.problems(during: bar)
        VStack(alignment: .leading, spacing: 0) {
            if !problems.isEmpty {
                PartTitle(phoneText("Issues")).padding(.top, 14)
                ForEach(problems, id: \.id) { ProblemRow(window: window, problem: $0, dated: true, last: $0.id == problems.last?.id) }
            }
            PartTitle(phoneText("Exits")).padding(.top, 14)
            if ways.isEmpty { Text(phoneText("No traffic")).font(.subheadline).foregroundStyle(Theme.t3).frame(minHeight: 44) }
            ForEach(ways, id: \.outbound) { way in
                let name = window.store.outboundName(way.outbound)
                Button { window.choose([LinkPoint(.exit(way.outbound), name)]) } label: {
                    SideBySide(spacing: 14) {
                        Text(name).font(.body).foregroundStyle(Theme.t1).nameLines(typeSize).frame(maxWidth: .infinity, alignment: .leading)
                        HStack(spacing: 14) {
                            Text("↓ " + Format.bytes(Double(way.downloadedBytes))).foregroundStyle(Theme.downText)
                            Text("↑ " + Format.bytes(Double(way.uploadedBytes))).foregroundStyle(Theme.upText)
                        }.lineLimit(1).minimumScaleFactor(typeSize.isAccessibilitySize ? 0.6 : 1).layoutPriority(1)
                    }
                    .font(.subheadline.monospacedDigit()).padding(.vertical, 7).frame(minHeight: 48).partRow(last: way.outbound == ways.last?.outbound)
                    .contentShape(Rectangle())
                }.buttonStyle(ListRowStyle())
            }
        }
    }
}

/// The latest problems, and what moved the most.
private struct DayParts: View {
    let window: WindowModel
    let report: DiscoveryReport
    private static let problems = 3, movers = 5

    var body: some View {
        let _ = window.tick / 60
        let listed = report.listed
        VStack(alignment: .leading, spacing: 0) {
            if report.loaded {
                PartTitle(phoneText("Issues"), more: listed.count > Self.problems ? phoneText("All (\(listed.count))") : nil) { window.trail.append(.problems) }.padding(.top, 14)
                if listed.isEmpty { Text(phoneText("No issues")).font(.subheadline).foregroundStyle(Theme.t3).frame(minHeight: 44) }
                let shown = listed.prefix(Self.problems)
                ForEach(shown, id: \.id) { ProblemRow(window: window, problem: $0, dated: true, last: $0.id == shown.last?.id) }
            }
            ZStack(alignment: .topLeading) {
                if report.overview != nil {
                    VStack(alignment: .leading, spacing: 0) {
                        if report.namesApps { movers(.source, phoneText("Top apps by traffic")) }
                        movers(.site, phoneText("Top sites by traffic"))
                    }.id(DayPlot.Look(report, picked: false)).transition(.inTurn)
                }
            }
        }
    }

    @ViewBuilder private func movers(_ axis: LinkKey.Axis, _ title: String) -> some View {
        let rows = report.movers(axis, appName: window.appName)
        PartTitle(title, more: rows.count > Self.movers ? phoneText("All") : nil) { window.trail.append(.movers(axis)) }.padding(.top, 20)
        if rows.isEmpty { Text(phoneText("No data")).font(.subheadline).foregroundStyle(Theme.t3).frame(minHeight: 44) }
        let shown = rows.prefix(Self.movers), most = max(1, rows.first?.total ?? 1)
        ForEach(shown) { MoverRow(window: window, item: $0, most: most, last: $0.id == shown.last?.id) }
    }
}

struct ProblemRow: View {
    let window: WindowModel
    let problem: InsightProblem
    /// Its day stands with it, where none stands above.
    var dated = false
    var last = false
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let words = window.store.words(problem), now = Date()
        Button { window.show(problem) } label: {
            HStack(spacing: 12) {
                ProblemMark(words: words, size: 16).frame(width: 26)
                VStack(alignment: .leading, spacing: 2) {
                    Text(words.title).font(.body).foregroundStyle(Theme.t1).nameLines(typeSize)
                    Text(dated ? words.full(now) : words.when(now)).font(.footnote.monospacedDigit()).foregroundStyle(Theme.t3).nameLines(typeSize)
                }
                Spacer(minLength: 0)
                Image(systemName: "chevron.right").font(.caption.weight(.semibold)).foregroundStyle(Theme.t4)
            }
            .padding(.vertical, 7).frame(minHeight: 54).partRow(line: 38, last: last).contentShape(Rectangle())
        }
        .buttonStyle(ListRowStyle()).accessibilityIdentifier("problem-row")
    }
}

struct MoverRow: View {
    let window: WindowModel
    let item: DiscoveryReport.Mover
    let most: UInt64
    var last = false
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let (number, unit) = Format.splitBytes(Double(item.total))
        Button { window.choose([item.point]) } label: {
            HStack(spacing: 12) {
                LinkIdentity(point: item.point, size: 28)
                VStack(alignment: .leading, spacing: 6) {
                    SideBySide(spacing: 8) {
                        Text(item.point.title).font(.body).foregroundStyle(Theme.t1).nameLines(typeSize)
                        if let note = item.note {
                            Text(item.said).font(.footnote).foregroundStyle(note == .failing ? Theme.danger : Theme.reject).fixedSize()
                        }
                        if !typeSize.isAccessibilitySize { Spacer(minLength: 0) }
                        HStack(alignment: .firstTextBaseline, spacing: 3) {
                            Text(number).font(.body.weight(.medium)).foregroundStyle(Theme.t1)
                            Text(unit).font(.footnote).foregroundStyle(Theme.t3)
                        }.monospacedDigit().fixedSize()
                    }
                    GeometryReader { area in
                        let part = { (bytes: UInt64) in max(1.5, (area.size.width - 2) * CGFloat(bytes) / CGFloat(max(1, most))) }
                        HStack(spacing: 2) {
                            RoundedRectangle(cornerRadius: 2).fill(Theme.downBar).frame(width: part(item.down))
                            RoundedRectangle(cornerRadius: 2).fill(Theme.upBar).frame(width: part(item.up))
                        }
                    }.frame(height: 5).accessibilityHidden(true)
                }
            }
            .lineLimit(1).padding(.vertical, 8).frame(minHeight: 54).partRow(line: 40, last: last).contentShape(Rectangle())
        }
        .buttonStyle(ListRowStyle()).accessibilityElement(children: .combine).accessibilityIdentifier("mover-row")
    }
}

// MARK: - All of them

/// Every problem that is kept, those that hold now first and the others under their day.
struct ProblemsPage: View {
    let window: WindowModel
    let report: DiscoveryReport

    var body: some View {
        let _ = window.tick / 60
        let now = Date(), query = report.search.trimmingCharacters(in: .whitespaces)
        let problems = report.listed.filter { query.isEmpty || window.store.words($0).title.localizedCaseInsensitiveContains(query) }
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                ForEach(ProblemDay.group(problems, now: now)) { day in
                    Text(day.title).font(.subheadline.weight(.medium)).foregroundStyle(Theme.t3).padding(.top, 20).padding(.bottom, 2)
                        .accessibilityAddTraits(.isHeader)
                    ForEach(day.problems, id: \.id) { ProblemRow(window: window, problem: $0, last: $0.id == day.problems.last?.id) }
                }
            }.padding(.horizontal, 20).padding(.bottom, 28).frame(maxWidth: 820).frame(maxWidth: .infinity)
        }
        .overlay {
            if !report.loaded { LateProgress() } else if problems.isEmpty { Text(query.isEmpty ? phoneText("No issues") : phoneText("No matching issues")).font(.subheadline).foregroundStyle(Theme.t3) }
        }
        .workspacePage()
        .navigationTitle(phoneText("Issues")).navigationBarTitleDisplayMode(.inline)
        .pageSearch(Bindable(report).search, prompt: phoneText("Search issues"), pushed: true)
        .onDisappear { report.search = "" }
    }
}

/// All the apps, or all the sites, by what they moved.
struct MoversPage: View {
    let window: WindowModel
    let report: DiscoveryReport
    let axis: LinkKey.Axis

    var body: some View {
        let rows = report.movers(axis, appName: window.appName)
        let most = (axis == .source ? report.apps.map { $0.downloadedBytes &+ $0.uploadedBytes } : report.sites.map { $0.downloadedBytes &+ $0.uploadedBytes }).max() ?? 1
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                ForEach(rows) { MoverRow(window: window, item: $0, most: most, last: $0.id == rows.last?.id) }
            }.padding(.horizontal, 20).padding(.bottom, 28).frame(maxWidth: 820).frame(maxWidth: .infinity)
        }
        .overlay {
            if report.overview == nil { LateProgress() } else if rows.isEmpty { Text(report.search.isEmpty ? phoneText("No data") : phoneText("No matching results")).font(.subheadline).foregroundStyle(Theme.t3) }
        }
        .workspacePage()
        .navigationTitle(axis == .source ? phoneText("Top apps by traffic") : phoneText("Top sites by traffic")).navigationBarTitleDisplayMode(.inline)
        .navigationSubtitle(report.span.title)
        .pageSearch(Bindable(report).search, prompt: axis == .source ? phoneText("Search apps") : phoneText("Search sites"), pushed: true)
        .onDisappear { report.search = "" }
    }
}
