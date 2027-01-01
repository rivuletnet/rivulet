import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// One problem: what can be done about it, where it was slow or what failed, and what it did
/// to the sites.
struct ProblemPage: View {
    let window: WindowModel
    let id: UInt64

    private var report: DiscoveryReport { window.discovery }

    var body: some View {
        let _ = window.tick / 60
        let detail = report.detail?.problem.id == id ? report.detail : nil
        ScrollView {
            VStack {
                if let problem = window.problem(id) {
                    content(problem, detail: detail)
                        .padding(.horizontal, 20).padding(.top, 14).padding(.bottom, 28)
                        .frame(maxWidth: 820, alignment: .leading)
                }
            }.frame(maxWidth: .infinity)
        }
        .onAppear { window.leaveLost(id) }
        .onChange(of: window.lost(id)) { window.leaveLost(id) }
        .defaultScrollAnchor(Screenshot.atBottom("object") ? .bottom : nil)
        .workspacePage()
        .navigationTitle(phoneText("Issues")).navigationBarTitleDisplayMode(.inline)
    }

    private func content(_ problem: InsightProblem, detail: InsightProblemDetail?) -> some View {
        let words = window.store.words(problem)
        return VStack(alignment: .leading, spacing: 24) {
            VStack(alignment: .leading, spacing: 16) {
                PageHead(title: words.headline) { ProblemIcon(problem: problem, network: window.store.network(problem.object.name)?.kind) } note: {
                    Text(words.full(Date())).foregroundStyle(Theme.t3).monospacedDigit()
                }
                if problem.endedMs == nil, problem.object.kind == .node {
                    FlowLayout(spacing: 10, lineSpacing: 10) {
                        TestNodes(store: window.store, tags: window.subjects.candidates(besides: problem.object.name))
                        SwitchAway(window: window, from: problem.object.name)
                        TestResult(store: window.store, tag: problem.object.name)
                    }.pageActions()
                }
            }
            if let curve = detail?.curve, let first = curve.points.first, let last = curve.points.last,
               curve.points.contains(where: { $0.medianMs != nil }) {
                VStack(alignment: .leading, spacing: 10) {
                    PartTitle(curve.leg.title)
                    MeasureCurve(curve: curve, range: first.startMs..<max(first.startMs + 1, last.startMs + last.durationMs),
                                 stretch: problem.startedMs..<max(problem.startedMs + 1, problem.lastMs), live: problem.endedMs == nil)
                        .frame(height: 150)
                }
            }
            let measures = problem.shownMeasures
            if !measures.isEmpty { Measures(window: window, measures: measures) }
            facts(problem, words)
            Affected(window: window, problem: problem)
            if report.kept > 0 {
                LinksRow(count: Int(report.kept)) { Task { await window.showConnections(of: problem) } }
            }
        }
    }

    /// What is known besides the times, and what moved while it ran.
    private func facts(_ problem: InsightProblem, _ words: ProblemWords) -> some View {
        Grid(alignment: .leading, horizontalSpacing: 20, verticalSpacing: 10) {
            ForEach(words.facts) { fact in
                FactRow {
                    Text(fact.label).foregroundStyle(Theme.t3).truncationMode(.middle).frame(maxWidth: 150, alignment: .leading).fixedSize(horizontal: true, vertical: false)
                } value: {
                    Text(fact.value).foregroundStyle(fact.bad ? Theme.danger : Theme.t1).lineLimit(3)
                }
            }
            if problem.downloadedBytes > 0 || problem.uploadedBytes > 0 {
                FactRow { Text(TextTable.text(.event, "traffic")).foregroundStyle(Theme.t3) } value: {
                    FlowLayout(spacing: 16, lineSpacing: 4) {
                        Arrow(up: false, text: Format.bytes(Double(problem.downloadedBytes)))
                        Arrow(up: true, text: Format.bytes(Double(problem.uploadedBytes)))
                    }
                }
            }
        }.font(.subheadline.monospacedDigit()).lineLimit(1)
    }
}

/// What each part of the way took, against what it usually takes.
private struct Measures: View {
    let window: WindowModel
    let measures: [InsightProblemMeasure]

    var body: some View {
        let scale = MeasureMeter.scale(measures.map(\.time))
        VStack(spacing: 0) {
            ForEach(Array(measures.enumerated()), id: \.offset) { i, measure in
                let outbound = measure.leg == .node ? measure.outbound : nil
                let line = VStack(spacing: 5) {
                    HStack(spacing: 8) {
                        Text(outbound.map(window.store.outboundName) ?? measure.leg.title).foregroundStyle(Theme.t1).truncationMode(.middle)
                        Spacer(minLength: 0)
                        Milliseconds(value: measure.time.nowMs, size: 16, style: .body, weight: .semibold)
                    }.font(.body)
                    MeasureMeter(time: measure.time, scale: scale, slow: measure.slow == true)
                }.lineLimit(1).padding(.vertical, 9).partRow(last: i == measures.count - 1).contentShape(Rectangle())
                if let outbound {
                    Button { window.choose([LinkPoint(.exit(outbound), window.store.outboundName(outbound))]) } label: { line }.buttonStyle(ListRowStyle())
                } else { line }
            }
        }
    }
}

/// The sites and the apps it was felt in.
private struct Affected: View {
    let window: WindowModel
    let problem: InsightProblem

    var body: some View {
        let sites = problem.sites ?? [], apps = problem.apps ?? []
        if sites.isEmpty, apps.isEmpty {
            Text(phoneText("No sites affected")).font(.subheadline).foregroundStyle(Theme.t3)
        }
        if !sites.isEmpty {
            VStack(alignment: .leading, spacing: 0) {
                PartTitle(problem.sitesTitle)
                ForEach(sites, id: \.site.key) { item in
                    let point = LinkPoint(site: item.site)
                    NameRow(window: window, point: point, last: item.site.key == sites.last?.site.key && problem.sitesTotal <= sites.count) {
                        if item.condition == .failing {
                            Text(phoneText("\(String(item.failed)) / \(String(item.flows)) failed")).foregroundStyle(Theme.danger)
                        } else if item.condition != .fine {
                            Milliseconds(value: item.response.nowMs)
                        }
                    }
                }
                if problem.sitesTotal > sites.count {
                    Text(phoneText("\(problem.sitesTotal - UInt64(sites.count)) more")).font(.subheadline.monospacedDigit()).foregroundStyle(Theme.t3).frame(minHeight: 44)
                }
            }
        }
        if !apps.isEmpty {
            VStack(alignment: .leading, spacing: 0) {
                PartTitle(phoneText("Apps using the network then"))
                ForEach(apps, id: \.key) { item in
                    let origin = window.discovery.origin(item)
                    NameRow(window: window, point: LinkPoint(.source(origin.kind.rawValue, origin.key), InsightConnections.name(origin, appName: window.appName)),
                            last: item.key == apps.last?.key) {
                        Text(Format.bytes(Double(item.downloadedBytes &+ item.uploadedBytes))).foregroundStyle(Theme.t3)
                    }
                }
            }
        }
    }
}

// MARK: - Parts of a page about one thing

/// Its icon, its name in full and what is said of it.
struct PageHead<Icon: View, Note: View>: View {
    let title: String
    @ViewBuilder let icon: () -> Icon
    @ViewBuilder let note: () -> Note

    var body: some View {
        HStack(spacing: 14) {
            icon()
            VStack(alignment: .leading, spacing: 3) {
                Text(title).font(.title3.weight(.semibold)).foregroundStyle(Theme.t1).lineLimit(3).fixedSize(horizontal: false, vertical: true)
                    .accessibilityAddTraits(.isHeader)
                note().font(.subheadline)
            }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// An app, a site or an outbound that leads to its page.
struct NameRow<Value: View>: View {
    let window: WindowModel
    let point: LinkPoint
    var last = false
    @Environment(\.dynamicTypeSize) private var typeSize
    @ViewBuilder let value: () -> Value

    var body: some View {
        let icon = point.id.axis != .exit
        Button { window.choose([point]) } label: {
            HStack(spacing: 12) {
                if icon { LinkIdentity(point: point, size: 28) }
                SideBySide {
                    Text(point.title).font(.body).foregroundStyle(Theme.t1).nameLines(typeSize).frame(maxWidth: .infinity, alignment: .leading)
                    value().lineLimit(1).fixedSize()
                }
            }
            .font(.subheadline.monospacedDigit()).padding(.vertical, 7).frame(minHeight: 48).partRow(line: icon ? 40 : 0, last: last).contentShape(Rectangle())
        }.buttonStyle(ListRowStyle()).accessibilityIdentifier("name-row")
    }
}

/// The way from a page about something to its connections.
struct LinksRow: View {
    let count: Int?
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            HStack(spacing: 6) {
                Text(InsightMode.links.title).font(.body.weight(.medium)).foregroundStyle(Theme.t1)
                Spacer(minLength: 0)
                if let count { Text(phoneText("\(count) connections")).font(.subheadline.monospacedDigit()).foregroundStyle(Theme.t3) }
                Image(systemName: "chevron.right").font(.caption.weight(.semibold)).foregroundStyle(Theme.t4)
            }
            .frame(minHeight: 50)
            .overlay(alignment: .top) { Theme.line.frame(height: 0.5) }
            .overlay(alignment: .bottom) { Theme.line.frame(height: 0.5) }
            .contentShape(Rectangle())
        }.buttonStyle(ListRowStyle()).accessibilityIdentifier("links-row")
    }
}

extension View {
    /// The buttons of a page about something.
    func pageActions() -> some View {
        buttonStyle(.glass).font(.subheadline.weight(.medium)).lineLimit(1).dynamicTypeSize(...DynamicTypeSize.accessibility1)
    }
}
