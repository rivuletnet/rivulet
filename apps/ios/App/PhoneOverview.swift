import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// The running home page. Each second only redraws the traffic, which alone stands on the page
/// itself; the glass panels under it follow the reports, which arrive every few seconds.
struct PhoneOverview: View {
    let model: WindowModel
    @Environment(\.horizontalSizeClass) private var width

    /// The rows of a panel; the headings lead to the rest.
    private static let rows = 5

    var body: some View {
        let readings = OverviewReadings(model.homeInput(), count: Self.rows)
        ScrollView {
            VStack(spacing: 0) {
                OverviewTraffic(model: model).padding(.horizontal, 22).padding(.top, 16).arrives(0, in: model)
                if let unavailable = model.insightUnavailable {
                    Label(unavailable, systemImage: "exclamationmark.triangle")
                        .font(.footnote).foregroundStyle(Theme.reject)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 22).padding(.top, 8)
                }
                VStack(spacing: 12) {
                    panel(1) { OverviewTotals(model: model) }
                    panel(2) { NetworkPanel(model: model, network: readings.network, notes: readings.networkNotes) }
                    let columns = width == .regular
                        ? AnyLayout(HStackLayout(alignment: .top, spacing: 12)) : AnyLayout(VStackLayout(spacing: 12))
                    columns {
                        panel(3) {
                            if readings.direct {
                                DirectPanel(network: readings.network)
                            } else {
                                nodes(readings)
                            }
                        }
                        panel(4) { services(readings) }
                    }
                }
                .padding(.horizontal, 14).padding(.top, 14).padding(.bottom, 20)
            }
            .frame(maxWidth: 1120).frame(maxWidth: .infinity)
        }
        .defaultScrollAnchor(Screenshot.atBottom("home") ? .bottom : nil)
    }

    /// Glass is drawn by its container, which does not fade one piece of several: each has its own.
    private func panel(_ order: Int, @ViewBuilder _ content: () -> some View) -> some View {
        GlassEffectContainer(spacing: 0, content: content).arrives(order, in: model)
    }

    private func nodes(_ readings: OverviewReadings) -> some View {
        ReadingsPanel(
            model: model, title: readings.global ? phoneText("Global node") : Page.nodes.phoneTitle, service: false,
            read: readings.nodesRead, entries: Array(readings.nodes.prefix(Self.rows)), total: nil, limit: readings.limit
        ) { model.openConfigTarget(.members(.all)) }
    }

    private func services(_ readings: OverviewReadings) -> some View {
        ReadingsPanel(
            model: model, title: phoneText("Frequent services"), service: true,
            read: readings.servicesRead, entries: readings.services, total: readings.serviceCount, limit: readings.limit
        ) {
            model.showDiscoveries(network: model.store.info?.network?.id, opening: [.movers(.site)])
        }
    }
}

// MARK: - Traffic

/// 下载 and 上传 beside the range, then the bars about their line. Holding a bar shows its
/// rates in place of the current ones and its time under the chart.
private struct OverviewTraffic: View {
    @Bindable var model: WindowModel
    @State private var selected: Int?
    @State private var peaks = false
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let _ = model.tick
        let now = Date()
        let range = model.range
        // The kernel has not counted the current second yet.
        let latest = range == .minute ? now.addingTimeInterval(-1) : now
        let slots = Traffic.slots(model.rates(range, now: now), range: range, now: latest)
        let inspected = selected.flatMap { slots.indices.contains($0) ? slots[$0] : nil }
        let point = inspected ?? (model.store.seconds.isEmpty ? nil : model.store.current)
        let average = inspected != nil && range != .minute
        let peak = model.peak(range, now: now)
        let shown = slots.contains { $0 != nil } ? peak : nil
        VStack(spacing: 14) {
            // The range stands over the end of the upload's column, as on the Mac; large text
            // puts it on a line of its own.
            ViewThatFits(in: .horizontal) {
                Grid(alignment: .topLeading, horizontalSpacing: 18, verticalSpacing: 0) {
                    GridRow {
                        label(upload: false, average: average).frame(minHeight: 32)
                        HStack(spacing: 8) {
                            label(upload: true, average: average)
                            Spacer(minLength: 0)
                            picker
                        }
                        .frame(minHeight: 32)
                    }
                    GridRow {
                        Rate(value: point?.down, peak: peaks ? shown?.down : nil, still: inspected != nil)
                            .frame(minWidth: 112, alignment: .leading)
                        Rate(value: point?.up, peak: peaks ? shown?.up : nil, still: inspected != nil)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                VStack(alignment: .leading, spacing: 12) {
                    picker
                    let columns = typeSize.isAccessibilitySize
                        ? AnyLayout(VStackLayout(alignment: .leading, spacing: 12)) : AnyLayout(HStackLayout(alignment: .top, spacing: 18))
                    columns {
                        VStack(alignment: .leading, spacing: 2) {
                            label(upload: false, average: average)
                            Rate(value: point?.down, peak: peaks ? shown?.down : nil, still: inspected != nil)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        VStack(alignment: .leading, spacing: 2) {
                            label(upload: true, average: average)
                            Rate(value: point?.up, peak: peaks ? shown?.up : nil, still: inspected != nil)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
            }
            .contentShape(Rectangle())
            .onTapGesture { peaks.toggle() }
            VStack(spacing: 5) {
                Bars(slots: slots, range: range, selected: $selected).frame(height: 128)
                axis(inspected)
            }
        }
        .onChange(of: range) { selected = nil }
        .accessibilityElement(children: .contain)
    }

    private var picker: some View {
        WorkspaceSegments(title: phoneText("Traffic period"), options: TrafficRange.allCases, selection: $model.range) { period, active in
            Text(period.label)
                .font(.caption.weight(active ? .semibold : .medium))
                .padding(.horizontal, 9).frame(minWidth: 46, minHeight: 27)
        }
        // Three words beside each other have to stay within the narrowest screen.
        .dynamicTypeSize(...DynamicTypeSize.accessibility2)
        .sensoryFeedback(.selection, trigger: model.range)
    }

    private func label(upload: Bool, average: Bool) -> some View {
        let title = if average {
            upload ? phoneText("Avg. upload") : phoneText("Avg. download")
        } else {
            upload ? phoneText("Upload") : phoneText("Download")
        }
        return HStack(spacing: 4) {
            Image(systemName: upload ? "arrow.up" : "arrow.down").font(.caption.weight(.semibold))
            Text(title).font(.subheadline.weight(.medium))
        }
        .foregroundStyle(upload ? Theme.upText : Theme.downText)
        .lineLimit(1).fixedSize()
    }

    private func axis(_ inspected: RatePoint?) -> some View {
        let (start, end) = TrafficChart.overviewAxis(model.range)
        return HStack {
            Text(start)
            Spacer()
            Text(end)
        }
        .foregroundStyle(OverviewCaption())
        .overlay {
            if let inspected { Text(stamp(inspected)).foregroundStyle(.primary) }
        }
        .font(.caption2.monospacedDigit())
    }

    private func stamp(_ point: RatePoint) -> String {
        switch model.range {
        case .minute: Format.clock(point.t)
        case .hour: TimelineRows.clock(point.t)
        case .day: phoneText("Hour starting at \(TimelineRows.clock(point.t))")
        }
    }
}

private struct Rate: View {
    let value: Double?
    let peak: Double?
    /// A pointed-at sample shows at once.
    let still: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let (number, unit) = value.map(Format.splitRate) ?? ("—", "")
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .firstTextBaseline, spacing: 5) {
                Text(number)
                    .font(.system(.title, weight: .medium).monospacedDigit())
                    .contentTransition(.numericText(value: value ?? 0))
                    .animation(reduceMotion || still ? nil : .snappy, value: value)
                Text(unit).font(.footnote).foregroundStyle(OverviewCaption())
            }
            .lineLimit(1).fixedSize()
            if let peak {
                Text(phoneText("Peak ") + Format.rate(peak)).font(.caption2.monospacedDigit()).foregroundStyle(OverviewCaption())
            }
        }
        .accessibilityElement(children: .combine)
    }
}

/// Held, then moved along: a scroll that starts on the chart still scrolls.
private struct Bars: View {
    let slots: [RatePoint?]
    let range: TrafficRange
    @Binding var selected: Int?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        GeometryReader { area in
            plot(in: area.size)
                .transition(.identity)
                .contentShape(Rectangle())
                .gesture(
                    LongPressGesture(minimumDuration: 0.2).sequenced(before: DragGesture(minimumDistance: 0))
                        .onChanged { value in
                            guard case .second(true, let drag?) = value, area.size.width > 0 else { return }
                            let i = Int(drag.location.x / area.size.width * CGFloat(slots.count))
                            if slots.indices.contains(i), slots[i] != nil { selected = i }
                        }
                        .onEnded { _ in selected = nil })
        }
        .sensoryFeedback(.selection, trigger: selected)
    }

    @ViewBuilder private func plot(in size: CGSize) -> some View {
        if range == .minute, selected == nil, !reduceMotion {
            LiveTrafficBars(slots: slots, size: size)
        } else {
            TrafficBars(slots: slots, selected: selected, look: .overview)
        }
    }
}

/// 今日流量 and 活动连接 on one piece of glass, a line each with what they are made of.
private struct OverviewTotals: View {
    let model: WindowModel
    @State private var showDay = Screenshot.opens("day")

    var body: some View {
        let today = model.today()
        GlassPanel {
            Button { showDay = true } label: {
                TotalLine(
                    symbol: "chart.pie", title: phoneText("Today’s traffic"), value: model.historyRead ? Format.bytes(Double(today.down + today.up)) : "—",
                    details: model.historyRead ? ["↓ \(Format.bytes(Double(today.down)))   ↑ \(Format.bytes(Double(today.up)))"] : [])
            }
            .popover(isPresented: $showDay) { DailyTraffic(model: model) { showDay = false } }
            .padding(.top, 4)
            Button { model.openActiveConnections() } label: {
                TotalLine(
                    symbol: "link", title: phoneText("Active connections"), value: model.stats.map { String($0.usersFlows) } ?? "—",
                    details: model.stats.map { stats in
                        [true, false].map { HomeData.activeCaption(stats.outbounds, roles: model.store.summary.roles, named: $0) }
                    } ?? [])
            }
            .padding(.bottom, 4)
        }
        .buttonStyle(OverviewButtonStyle(verticalInset: 2))
    }
}

private struct TotalLine: View {
    let symbol: String
    let title: String
    let value: String
    /// What the value is made of, in full and then shorter for a narrow screen.
    let details: [String]
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let large = typeSize.isAccessibilitySize
        ViewThatFits(in: .horizontal) {
            if !large {
                ForEach(details.indices, id: \.self) { index in
                    HStack(alignment: .firstTextBaseline, spacing: 0) {
                        reading.fixedSize()
                        Spacer(minLength: 8)
                        Text(details[index]).font(.caption).foregroundStyle(OverviewCaption()).fixedSize()
                    }
                }
            }
            VStack(alignment: .leading, spacing: 2) {
                reading
                if let detail = details.first {
                    Text(detail).font(.caption).foregroundStyle(OverviewCaption()).padding(.leading, large ? 0 : 29)
                }
            }
            .padding(.vertical, large ? 10 : 4)
        }
        .monospacedDigit()
        .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
        .contentShape(Rectangle())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(title + " " + value + (details.first.map { PhoneLanguage.listSeparator + $0 } ?? ""))
    }

    private var reading: some View {
        let parts = value.split(separator: " ", maxSplits: 1)
        let large = typeSize.isAccessibilitySize
        let layout = large ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2)) : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 0))
        return layout {
            if !large {
                Image(systemName: symbol).font(.footnote.weight(.medium)).foregroundStyle(OverviewCaption())
                    .frame(width: 22, alignment: .leading).padding(.trailing, 7)
            }
            Text(title).font(.subheadline).foregroundStyle(.primary.opacity(0.73)).layoutPriority(1)
            HStack(alignment: .firstTextBaseline, spacing: 0) {
                Text(parts.first.map(String.init) ?? "—").font(.callout.weight(.medium)).padding(.leading, large ? 0 : 10)
                if parts.count == 2 {
                    Text(parts[1]).font(.footnote).foregroundStyle(OverviewCaption()).padding(.leading, 4)
                }
                Image(systemName: "chevron.right").font(.system(size: 10, weight: .medium)).foregroundStyle(.secondary).padding(.leading, 6)
            }
            .fixedSize()
        }
    }
}

// MARK: - Panels

/// A large piece of glass over the page's gradient.
private struct GlassPanel<Content: View>: View {
    @ViewBuilder let content: () -> Content

    var body: some View {
        VStack(alignment: .leading, spacing: 0, content: content)
            .padding(.horizontal, 16)
            .frame(maxWidth: .infinity, alignment: .topLeading)
            .workspaceGlass(.rect(cornerRadius: 24))
    }
}

private struct ReadingsPanel: View {
    let model: WindowModel
    let title: String
    let service: Bool
    let read: Bool
    let entries: [OverviewReadings.Entry]
    let total: Int?
    let limit: Double
    let open: () -> Void

    var body: some View {
        GlassPanel {
            Button(action: open) {
                HStack(spacing: 7) {
                    GlyphView(service ? .site : .node, drawn: 21).font(.system(size: 17, weight: .medium))
                        .frame(width: 22, alignment: .leading).foregroundStyle(OverviewCaption()).accessibilityHidden(true)
                    Text(title).font(.headline).layoutPriority(1)
                    if let total, total > 0 { Text(String(total)).font(.subheadline.monospacedDigit()).foregroundStyle(OverviewCaption()) }
                    Image(systemName: "chevron.right").font(.system(size: 11, weight: .medium)).foregroundStyle(.tertiary)
                    Spacer(minLength: 6)
                    if !entries.isEmpty {
                        ViewThatFits(in: .horizontal) {
                            Text(service ? phoneText("Time to first byte") : phoneText("Round-trip time")).font(.caption).foregroundStyle(OverviewCaption()).fixedSize()
                            Color.clear.frame(width: 0, height: 0)
                        }
                    }
                }
                .lineLimit(1).frame(minHeight: 48).contentShape(Rectangle())
            }
            .buttonStyle(OverviewButtonStyle(verticalInset: 4))
            if entries.isEmpty, !read {
                // The room of what is still being read.
                Color.clear.frame(height: 52 * 3)
            } else if entries.isEmpty {
                Text(phoneText("No data yet")).font(.subheadline).foregroundStyle(OverviewCaption()).frame(minHeight: 50)
            }
            ForEach(entries) { entry in
                ReadingRow(
                    model: model, entry: entry, limit: limit,
                    details: Screenshot.opens("reading") && entry.id == entries.first?.id && !service)
            }
            Color.clear.frame(height: 8)
        }
    }
}

private struct ReadingRow: View {
    let model: WindowModel
    let entry: OverviewReadings.Entry
    let limit: Double
    @State var details = false
    @Environment(\.colorScheme) private var scheme
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        Button { details = true } label: {
            HStack(spacing: 10) {
                if let site = entry.service {
                    let domain = site.siteDomain.flatMap { SiteIcons.shared.icon(for: $0) == nil ? nil : $0 }
                    SiteIconView(domain: domain, name: entry.title, size: 26).accessibilityHidden(true)
                }
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 5) {
                        Text(entry.title).font(.subheadline)
                        if entry.flagObject {
                            Image(systemName: "exclamationmark.triangle.fill").font(.caption2).foregroundStyle(Theme.reject)
                        }
                    }
                    if !entry.subtitle.isEmpty {
                        Text(entry.subtitle).font(.caption).foregroundStyle(OverviewCaption())
                            .truncationMode(entry.service == nil ? .tail : .middle)
                    }
                }
                .truncationMode(.middle).frame(maxWidth: .infinity, alignment: .leading)
                figure
                if !typeSize.isAccessibilitySize {
                    OverviewLatencyBar(
                        measure: entry.bar, limit: limit, color: entry.highlightReading ? Theme.reject : Theme.legNode
                    )
                    .frame(width: 58, height: 12)
                }
            }
            .lineLimit(1).padding(.vertical, 5).frame(minHeight: 52)
        }
        .buttonStyle(OverviewButtonStyle(presented: details, verticalInset: 2))
        .accessibilityLabel(entry.hint)
        .popover(isPresented: $details) { ReadingDetails(model: model, entry: entry) }
    }

    private var figure: some View {
        let warning = Theme.reject.mix(with: Theme.t1, by: scheme == .dark ? 0.2 : 0.34)
        let parts = entry.reading.split(separator: " ", maxSplits: 1)
        return VStack(alignment: .trailing, spacing: 2) {
            HStack(alignment: .firstTextBaseline, spacing: 3) {
                if entry.probe != nil { Text(entry.metric).font(.caption2).foregroundStyle(OverviewCaption()) }
                Text(parts.first ?? "—").font(.subheadline.weight(.medium))
                    .foregroundStyle(entry.highlightReading ? warning : (entry.bar == nil ? .secondary : .primary))
                if parts.count == 2 {
                    Text(parts[1]).font(.caption2).foregroundStyle(entry.highlightReading ? warning : .secondary)
                }
            }
            if entry.highlightReading, let comparison = entry.comparison {
                Text(comparison).font(.caption2).foregroundStyle(OverviewCaption())
            }
        }
        .monospacedDigit().fixedSize()
    }
}

/// Everything goes direct: the network's own figures where the nodes would be.
private struct DirectPanel: View {
    let network: HomeLayers.Network

    var body: some View {
        GlassPanel {
            VStack(alignment: .leading, spacing: 13) {
                Label(TextTable.text(.word, "mode.direct"), systemImage: "arrow.up.right").font(.headline)
                OverviewValue(phoneText("Direct latency"), network.direct.map { Format.ms($0.median) } ?? "—")
                if let value = network.direct?.reference { OverviewValue(phoneText("Typical"), Format.ms(value)) }
                if let share = network.share { OverviewValue(phoneText("Direct traffic share"), OverviewReadings.percent(share)) }
                OverviewValue(phoneText("Connection history"), "TCP \(network.tcpFlows)   UDP \(network.udpFlows)")
            }
            .font(.subheadline).padding(.vertical, 14)
        }
    }
}

/// The network in use, its families, what a direct connection takes, and the kernel's own
/// memory and time up: one piece of glass, two lines.
private struct NetworkPanel: View {
    let model: WindowModel
    let network: HomeLayers.Network
    let notes: [HomeConclusions.Line]
    @State private var showNetwork = Screenshot.opens("network")
    @State private var showRuntime = false
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        GlassPanel {
            Button { showNetwork = true } label: { identity }
                .buttonStyle(OverviewButtonStyle(presented: showNetwork, verticalInset: 4))
                .popover(isPresented: $showNetwork) { OverviewNetworkDetails(model: model, network: network, notes: notes) }
            // Beside each other when the type leaves room, whatever the readings are now.
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .firstTextBaseline, spacing: 14) {
                    direct.frame(minWidth: 138)
                    runtime(.trailing)
                }
                VStack(alignment: .leading, spacing: 12) {
                    direct
                    runtime(.leading)
                }
            }
            .padding(.top, 2).padding(.bottom, 14)
        }
    }

    private var identity: some View {
        let problem = notes.contains { $0.tone == .problem }
        let large = typeSize.isAccessibilitySize
        let layout = large ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2)) : AnyLayout(HStackLayout(spacing: 0))
        return layout {
            HStack(spacing: 7) {
                GlyphView(NetworkSymbol.of(network.kind)).font(.system(size: 17, weight: .medium))
                    .frame(width: 22, alignment: .leading).accessibilityHidden(true)
                    .foregroundStyle(problem ? AnyShapeStyle(Theme.reject) : AnyShapeStyle(OverviewCaption()))
                Text(network.name ?? phoneText("Unknown network")).font(.headline).lineLimit(1).truncationMode(.middle)
                Image(systemName: "chevron.right").font(.system(size: 11, weight: .medium)).foregroundStyle(.tertiary)
            }
            if !large { Spacer(minLength: 15) }
            FamilyMarks(network: network).fixedSize().layoutPriority(1)
        }
        .padding(.vertical, large ? 10 : 0)
        .frame(minHeight: 48).contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }

    private var direct: some View {
        let slower = network.connectSlower
        let highest = max(network.direct?.median ?? 0, network.direct?.reference ?? 0)
        let parts = (network.direct.map { Format.ms($0.median) } ?? "—").split(separator: " ", maxSplits: 1)
        let usual = network.direct?.reference.map { Text(phoneText("Typically ") + Format.ms($0)).font(.caption).foregroundStyle(OverviewCaption()) }
        return VStack(alignment: .leading, spacing: 5) {
            HStack(alignment: .firstTextBaseline, spacing: 3) {
                Text(TextTable.text(.word, "mode.direct")).font(.subheadline).foregroundStyle(.primary.opacity(0.73)).padding(.trailing, 5)
                Text(parts.first ?? "—").font(.title3.weight(.medium)).foregroundStyle(slower ? Theme.reject : Theme.t1)
                if parts.count == 2 { Text(parts[1]).font(.footnote).foregroundStyle(OverviewCaption()) }
            }
            if let measure = network.direct {
                HStack(spacing: 8) {
                    OverviewLatencyBar(
                        measure: measure, limit: max(100, (highest / 50).rounded(.up) * 50), color: slower ? Theme.reject : Theme.legLocal
                    )
                    .frame(minWidth: 44, maxWidth: 104).frame(height: 12)
                    usual.fixedSize()
                }
            }
        }
        .monospacedDigit().lineLimit(1)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }

    private func runtime(_ alignment: HorizontalAlignment) -> some View {
        let resident = model.stats?.residentBytes ?? 0
        return Button { showRuntime = true } label: {
            TimelineView(.periodic(from: .now, by: 30)) { context in
                // Beside the direct connection, a line for each of its lines, ending at the card's edge.
                VStack(alignment: alignment, spacing: 5) {
                    MarkedValue("memorychip", resident > 0 ? Format.bytes(Double(resident)) : "—", name: phoneText("Memory"), beside: .title3)
                    if let since = model.store.activeSinceMs {
                        MarkedValue("clock", HomeData.uptime(since: since, now: context.date), name: phoneText("Uptime"), beside: .caption)
                    }
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(OverviewButtonStyle(presented: showRuntime, verticalInset: -8))
        .fixedSize()
        .popover(isPresented: $showRuntime) { RuntimeDetails(model: model) }
    }
}

/// A figure behind the symbol that says what it is, on one baseline.
private struct MarkedValue: View {
    let symbol: String
    let value: String
    let name: String
    /// The type of the line this one stands next to, whose height it takes.
    let beside: Font

    init(_ symbol: String, _ value: String, name: String, beside: Font) {
        self.symbol = symbol
        self.value = value
        self.name = name
        self.beside = beside
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 0) {
            Text(verbatim: " ").font(beside).frame(width: 0)
            Image(systemName: symbol).font(.footnote.weight(.medium)).padding(.trailing, 5)
            Text(value).font(.footnote)
        }
        .monospacedDigit().lineLimit(1).foregroundStyle(OverviewCaption())
        .accessibilityElement(children: .ignore).accessibilityLabel(name + " " + value)
    }
}
