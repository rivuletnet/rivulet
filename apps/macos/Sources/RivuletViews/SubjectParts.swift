import RivuletControl
import RivuletKit
import SwiftUI

// The parts that a problem's page and an app's, a site's or an outbound's are made of.

package struct PanelTitle: View {
    let text: String
    package init(_ text: String) { self.text = text }
    package var body: some View {
        // A phone's page is one column, where a part's name leads it as any other's.
        Text(text).font(.overview(12, .title3, weight: HomeMetrics.compact ? .semibold : .medium))
            .foregroundStyle(HomeMetrics.compact ? Theme.t1 : Theme.t3).truncationMode(.middle)
            .accessibilityAddTraits(.isHeader)
    }
}

/// The sites' and apps' own icons; an outbound's glyph on a plate of the same size.
package struct SubjectIcon: View {
    let point: LinkPoint
    let size: CGFloat

    package init(point: LinkPoint, size: CGFloat) {
        self.point = point
        self.size = size
    }

    package var body: some View {
        if point.id.axis == .exit {
            GlyphView(LinkIdentity.glyph(point))
                .font(.system(size: size * 0.42, weight: .medium)).foregroundStyle(Theme.accentText)
                .frame(width: size, height: size)
                .background(Theme.accent.opacity(0.18), in: RoundedRectangle(cornerRadius: size * 0.24, style: .continuous))
                .accessibilityHidden(true)
        } else {
            LinkIdentity(point: point, size: size)
        }
    }
}

package struct ProblemIcon: View {
    let problem: InsightProblem
    let network: NetworkKind?

    /// `network` is the kind of the one it is about, where it is about one.
    package init(problem: InsightProblem, network: NetworkKind?) {
        self.problem = problem
        self.network = network
    }

    package var body: some View {
        if let site = problem.site {
            LinkIdentity(point: LinkPoint(site: site), size: 38)
        } else {
            GlyphView(glyph).font(.system(size: 16, weight: .medium)).foregroundStyle(Theme.accentText)
                .frame(width: 38, height: 38)
                .background(Theme.accent.opacity(0.18), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
                .accessibilityHidden(true)
        }
    }

    private var glyph: Glyph {
        switch problem.object.kind {
        case .node: AppObject.node.glyph
        case .network: problem.kind == .captivePortal ? "rectangle.portrait.and.arrow.right" : NetworkSymbol.of(network)
        case .group: AppObject.group.glyph
        case .device: "desktopcomputer"
        default: AppObject.site.glyph
        }
    }
}

/// How a site or an outbound is doing now, in a list.
package struct ConditionMark: View {
    let condition: InsightCondition
    let words: String

    package init(condition: InsightCondition, axis: LinkKey.Axis) {
        self.condition = condition
        words = condition.said(of: axis)
    }

    /// With the problem named: an app is caught in one of a site or a node.
    package init(_ trouble: Trouble, store: KernelStore) {
        condition = trouble.condition
        words = store.words(trouble.problem).title
    }

    package var body: some View {
        let failing = condition == .failing
        Image(systemName: failing ? "xmark.circle.fill" : "exclamationmark.triangle.fill")
            .font(.overview(10.5, .caption)).foregroundStyle(failing ? Theme.danger : Theme.reject)
            .help(words).accessibilityLabel(words)
    }
}

package struct ProblemMark: View {
    let words: ProblemWords
    let size: CGFloat

    package init(words: ProblemWords, size: CGFloat = 12) {
        self.words = words
        self.size = size
    }

    package var body: some View {
        Image(systemName: words.symbol).font(.system(size: size, weight: .medium)).foregroundStyle(Self.color(words.problem.tone))
            .accessibilityHidden(true)
    }

    package static func color(_ tone: InsightProblem.Tone) -> Color {
        switch tone {
        case .slow: Theme.reject
        case .failing: Theme.danger
        case .note: Theme.t3
        }
    }
}

/// `↓ 1.2 GB`.
package struct Arrow: View {
    let up: Bool
    let text: String

    package init(up: Bool, text: String) {
        self.up = up
        self.text = text
    }

    package var body: some View {
        HStack(spacing: 5) {
            Text(up ? "↑" : "↓").foregroundStyle(up ? Theme.upText : Theme.downText)
            Text(text).fixedSize()
        }.accessibilityElement(children: .ignore)
            .accessibilityLabel(TextTable.text(.word, up ? "side.upload" : "side.download") + " " + text)
    }
}

/// A row of a grid; where the text is very large, the value stands under its name.
package struct FactRow<Name: View, Value: View>: View {
    private let name: Name
    private let value: Value
    @Environment(\.dynamicTypeSize) private var typeSize

    package init(@ViewBuilder name: () -> Name, @ViewBuilder value: () -> Value) {
        self.name = name()
        self.value = value()
    }

    package var body: some View {
        if typeSize.isAccessibilitySize {
            VStack(alignment: .leading, spacing: 2) { name; value }
        } else {
            GridRow { name.gridColumnAlignment(.leading); value }
        }
    }
}

/// What stands under its name.
package struct SubjectFacts: View {
    let facts: [SubjectFact]

    package init(facts: [SubjectFact]) { self.facts = facts }

    package var body: some View {
        Grid(alignment: .leading, horizontalSpacing: HomeMetrics.compact ? 20 : 12, verticalSpacing: HomeMetrics.compact ? 9 : 5) {
            ForEach(facts) { fact in
                switch fact.value {
                case .text(let text): row(fact.name) { Text(text).truncationMode(.middle).help(text) }
                case .latency(let now, let usual):
                    row(fact.name) {
                        HStack(spacing: 6) {
                            Milliseconds(value: now, size: 12, weight: .semibold)
                            if let usual { Text(L("平时 ") + Format.ms(usual)).foregroundStyle(Theme.t3).minimumScaleFactor(0.85) }
                        }
                    }
                case .bytes(let down, let up): both(fact.name, Format.bytes(Double(down)), Format.bytes(Double(up)))
                case .rates(let down, let up): both(fact.name, Format.rate(Double(down)), Format.rate(Double(up)))
                }
            }
        }
    }

    private func row(_ name: String, @ViewBuilder value: () -> some View) -> some View {
        FactRow { Text(name).foregroundStyle(Theme.t3).fixedSize() } value: { value().monospacedDigit().foregroundStyle(Theme.t1) }
    }

    @ViewBuilder private func both(_ name: String, _ down: String, _ up: String) -> some View {
        #if os(macOS)
        row(name) { Arrow(up: false, text: down) }
        row("") { Arrow(up: true, text: up) }
        #else
        row(name) {
            FlowLayout(spacing: 16, lineSpacing: 4) {
                Arrow(up: false, text: down)
                Arrow(up: true, text: up)
            }
        }
        #endif
    }
}

// MARK: How it is doing

/// Over time, or where the time goes; for a site, also which of its hosts are in trouble.
package struct SubjectMiddle: View {
    let window: WindowModel
    let answer: SubjectReport.Answer
    let live: SubjectLive

    package init(window: WindowModel, answer: SubjectReport.Answer, live: SubjectLive) {
        self.window = window
        self.answer = answer
        self.live = live
    }

    package var body: some View {
        switch answer {
        case .site(let detail): SiteMiddle(detail: detail, live: live)
        case .exit(let use, let curve, _): ExitMiddle(window: window, use: use, curve: curve)
        case .app(_, let hours): AppMiddle(hours: hours)
        }
    }
}

private struct SiteMiddle: View {
    let detail: InsightSiteDetail
    let live: SubjectLive

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if live.fails {
                TroubledHosts(hosts: live.troubled, marked: live.trouble != nil)
            } else if let way = detail.outbounds.first, way.response.nowMs != nil, way.segments?.isEmpty == false {
                PanelTitle(L("打开 %@ 要多久", detail.usage.site.name ?? detail.usage.site.key))
                WayTimes(way: way, slowIn: detail.slowIn)
            } else {
                PanelTitle(L("打开 %@ 要多久", detail.usage.site.name ?? detail.usage.site.key))
                Text(L("样本太少")).foregroundStyle(Theme.t3)
            }
            if !live.fails, !live.troubled.isEmpty { TroubledHosts(hosts: live.troubled, marked: live.trouble != nil).padding(.top, 6) }
        }
    }
}

private struct ExitMiddle: View {
    let window: WindowModel
    let use: InsightOutboundUse
    let curve: InsightCurve?

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            PanelTitle(use.direct == true ? L("连接延迟") : InsightLeg.node.title)
            if let curve, let last = curve.points.last, curve.points.contains(where: { $0.medianMs != nil }) {
                let end = last.startMs + last.durationMs
                let problem = window.discovery.running(use.problem)
                let first = curve.points.first?.startMs ?? 0
                // A stretch that began an hour ago would be a sliver of the day.
                let start = problem.map { max(first, $0.startedMs - min($0.startedMs, max(45 * 60_000, end - min(end, $0.startedMs)))) } ?? first
                MeasureCurve(curve: curve, range: start..<max(start + 1, end), stretch: problem.map { $0.startedMs..<max($0.startedMs + 1, $0.lastMs) }, live: true)
                    .padding(.trailing, 4)
            } else {
                Text(L("样本太少")).foregroundStyle(Theme.t3)
            }
        }
    }
}

/// An app's day by the hour.
private struct AppMiddle: View {
    let hours: [InsightAppPoint]
    @State private var hover: Int?

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                PanelTitle(L("24 小时流量"))
                if let hover, hours.indices.contains(hover) {
                    let hour = hours[hover]
                    Text(TimelineRows.clock(hour.startMs, seconds: false)).foregroundStyle(Theme.t3)
                    Arrow(up: false, text: Format.bytes(Double(hour.counts.downloadedBytes)))
                    Arrow(up: true, text: Format.bytes(Double(hour.counts.uploadedBytes)))
                }
            }.monospacedDigit().frame(minHeight: 15)
            if !hours.isEmpty {
                Canvas { context, size in
                    let most = Double(max(1, hours.map { $0.counts.downloadedBytes &+ $0.counts.uploadedBytes }.max() ?? 1))
                    let step = size.width / CGFloat(hours.count), width = min(14, step - 2)
                    for (i, hour) in hours.enumerated() {
                        let x = step * CGFloat(i) + (step - width) / 2, bright = hover == nil || hover == i
                        let up = size.height * Double(hour.counts.uploadedBytes) / most
                        let down = max(hour.counts.downloadedBytes == 0 ? 1 : 2, size.height * Double(hour.counts.downloadedBytes) / most)
                        context.fill(Path(roundedRect: CGRect(x: x, y: size.height - down, width: width, height: down), cornerRadius: 2),
                                     with: .color(Theme.downBar.opacity(bright ? 0.9 : 0.45)))
                        if up >= 1 {
                            context.fill(Path(roundedRect: CGRect(x: x, y: size.height - down - up - 1, width: width, height: up), cornerRadius: 1),
                                         with: .color(Theme.upBar.opacity(bright ? 0.9 : 0.45)))
                        }
                    }
                }
                .overlay {
                    GeometryReader { area in
                        Color.clear.contentShape(Rectangle()).readsUnderPointer { at in
                            hover = at.map { min(hours.count - 1, max(0, Int($0.x / area.size.width * CGFloat(hours.count)))) }
                        }
                    }
                }
                .accessibilityHidden(true)
                HStack {
                    Text(TimelineRows.clock(hours.first?.startMs ?? 0, seconds: false))
                    Spacer()
                    Text(L("现在"))
                }.font(.overview(11, .caption2)).monospacedDigit().foregroundStyle(Theme.t3).padding(.top, -5)
            }
        }.padding(.trailing, 4)
    }
}

// MARK: What can be done

/// `更改走向…` for a site as a whole: in its menu and on its page. A followed configuration
/// takes no rule of its own.
package struct RerouteSiteButton: View {
    let flows: ConnectionsModel
    let point: LinkPoint
    var domains: [String]

    package init(flows: ConnectionsModel, point: LinkPoint, domains: [String] = []) {
        self.flows = flows
        self.point = point
        self.domains = domains
    }

    package var body: some View {
        if case .site(let key) = point.id, !flows.store.followed {
            Button(L("更改走向…"), systemImage: "arrow.triangle.branch") {
                flows.beginReroute(site: SiteKey(key: key, name: point.title == key ? nil : point.title), domains: domains)
            }
        }
    }
}

/// What can be done about it, none when that is nothing.
package struct SubjectActions: View {
    let window: WindowModel
    let model: FlowGroupsModel
    let answer: SubjectReport.Answer
    let live: SubjectLive

    package init(window: WindowModel, model: FlowGroupsModel, answer: SubjectReport.Answer, live: SubjectLive) {
        self.window = window
        self.model = model
        self.answer = answer
        self.live = live
    }

    package var body: some View {
        switch answer {
        case .site(let detail): SiteActions(window: window, model: model, detail: detail, live: live)
        case .exit(let use, _, _): ExitActions(window: window, use: use)
        case .app: EmptyView()
        }
    }
}

/// `换到 hk-naive`, before the buttons that say for what: `只换 GitHub…`, `换整个代理组`.
/// The first of them stays on its line.
private struct SwitchTo<First: View>: View {
    let name: String
    @ViewBuilder let first: First
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let layout = typeSize.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading, spacing: 6)) : AnyLayout(HStackLayout(spacing: 8))
        layout {
            Text(L("换到 ") + MenuText.fitting(name, width: 110)).foregroundStyle(Theme.t3).padding(.leading, 4).help(name)
            first
        }.fixedSize()
    }
}

/// Changes all that goes through a group, or takes that back.
private struct SwitchGroup: View {
    let window: WindowModel
    let group, from, to: String
    var back = false

    var body: some View {
        let name = Labels.asGroup(group), short = MenuText.fitting(name, width: 90), to = window.store.outboundName(self.to)
        Button(back ? short + L("换回 ") + MenuText.fitting(to, width: 110) : (short.first?.isASCII == true ? L("换整个 ") : L("换整个")) + short) {
            window.subjects.switchGroup(group, from: from, to: self.to)
        }.fixedSize().help(name + (back ? L("换回 ") : L("换到 ")) + to).accessibilityLabel(name + (back ? L("换回 ") : L("换到 ")) + to)
    }
}

/// `测一下` for a node, along with those that could stand in for it when it is in trouble.
package struct TestNodes: View {
    let store: KernelStore
    let tags: [String]

    package init(store: KernelStore, tags: [String]) {
        self.store = store
        self.tags = tags
    }

    package var body: some View {
        let testing = tags.contains(where: store.isTesting)
        Button { store.test(tags) } label: {
            if testing { ProgressView().controlSize(.mini).frame(minWidth: 40) } else { Text(L("测一下")) }
        }.disabled(testing || !store.status.isOpen)
    }
}

/// What a test since the page opened found. Last of the actions, so that none moves for it.
package struct TestResult: View {
    let store: KernelStore
    let tag: String
    @State private var opened = InsightInterval.ms(Date())

    package init(store: KernelStore, tag: String) {
        self.store = store
        self.tag = tag
    }

    package var body: some View {
        // Read whatever else is known: a state gets its value when it is first asked for.
        let opened = opened
        if let result = store.measured(tag), result.testedAtMs >= opened, !store.isTesting(tag) {
            LatencyLabel(result: result, compact: true)
        }
    }
}

private struct SiteActions: View {
    let window: WindowModel
    let model: FlowGroupsModel
    let detail: InsightSiteDetail
    let live: SubjectLive

    var body: some View {
        let name = detail.usage.site.name ?? detail.usage.site.key
        FlowLayout(spacing: 8, lineSpacing: 7) {
            Button(L("测一下")) { window.examine(detail.testTarget.isEmpty ? detail.usage.site.key : detail.testTarget) }
            let current = detail.outbounds.first { $0.current == true }?.outbound
            if let reroute = window.subjects.reroute(of: detail.usage.site, live: live) {
                Button(MenuText.fitting(reroute.target, width: 110) + L(" 换回去")) { window.subjects.takeBack(reroute.id) }.fixedSize().help(reroute.target)
            } else if let change = window.subjects.standing.first(where: { $0.group == detail.group }) {
                SwitchGroup(window: window, group: change.group, from: change.to, to: change.from, back: true)
            } else if let way = window.subjects.better(detail, udp: live.usesUDP) {
                let whole = detail.group.flatMap { group in
                    current.flatMap { from in
                        window.store.isManual(group) && window.store.selected(group) == from
                            ? SwitchGroup(window: window, group: group, from: from, to: way.outbound) : nil
                    }
                }
                // In its place before its connections are read, so that nothing moves under the pointer.
                // A rule of its own cannot be added to a followed configuration.
                if !window.store.followed, live.latest != nil || !model.flows.loaded {
                    SwitchTo(name: window.store.outboundName(way.outbound)) {
                        Button(L("只换 ") + MenuText.fitting(name, width: 90) + "…") {
                            guard let row = live.latest else { return }
                            model.flows.beginReroute(row, to: way.outbound, site: Reroute.Site(detail.usage.site, domains: detail.domains))
                        }.buttonStyle(.borderedProminent).help(name).disabled(live.latest == nil)
                    }
                    whole
                } else if let whole {
                    SwitchTo(name: window.store.outboundName(way.outbound)) { whole }
                }
            } else {
                if let current { SwitchAway(window: window, from: current) }
                RerouteSiteButton(flows: model.flows, point: LinkPoint(site: detail.usage.site), domains: detail.domains).labelStyle(.titleOnly)
            }
        }
    }
}

private struct ExitActions: View {
    let window: WindowModel
    let use: InsightOutboundUse

    var body: some View {
        let store = window.store, tag = use.outbound
        FlowLayout(spacing: 8, lineSpacing: 7) {
            if use.direct != true {
                TestNodes(store: store, tags: window.discovery.trouble(of: tag) == nil ? [tag] : window.subjects.candidates(besides: tag))
            }
            SwitchAway(window: window, from: tag)
            if use.direct != true { TestResult(store: store, tag: tag) }
        }
    }
}

/// `换到 hk-naive [换整个代理组]` for a node in trouble, for the groups that use it; and the
/// way back once it was done here.
package struct SwitchAway: View {
    let window: WindowModel
    let from: String

    package init(window: WindowModel, from: String) {
        self.window = window
        self.from = from
    }

    private struct Way: Identifiable {
        let to: String
        var groups: [String]
        var id: String { to }
    }

    private var ways: [Way] {
        let report = window.subjects, discovery = window.discovery
        guard let trouble = discovery.trouble(of: from) else { return [] }
        let measured = discovery.measured(besides: from), conditions = discovery.conditions
        var out: [Way] = []
        for group in report.groups(using: from).prefix(2) {
            guard let to = report.better(than: from, in: group, conditions: conditions, measured: measured, since: trouble.startedMs) else { continue }
            if let same = out.firstIndex(where: { $0.to == to }) { out[same].groups.append(group) } else { out.append(Way(to: to, groups: [group])) }
        }
        return out
    }

    package var body: some View {
        let store = window.store
        ForEach(window.subjects.standing.filter { $0.from == from || $0.to == from }, id: \.group) { change in
            SwitchGroup(window: window, group: change.group, from: change.to, to: change.from, back: true)
        }
        ForEach(ways) { way in
            SwitchTo(name: store.outboundName(way.to)) { SwitchGroup(window: window, group: way.groups[0], from: from, to: way.to) }
            ForEach(way.groups.dropFirst(), id: \.self) { SwitchGroup(window: window, group: $0, from: from, to: way.to) }
        }
    }
}
