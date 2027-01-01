import RivuletControl
import SwiftUI

/// One problem: where it was slow or what failed, as far as that is known, and beside it
/// what it did to the sites.
struct ProblemPanel: View {
    let window: WindowModel
    let problem: InsightProblem
    let detail: InsightProblemDetail?
    let width: CGFloat

    private var words: ProblemWords { window.store.words(problem) }

    var body: some View {
        let side = min(400, max(218, width * 0.38))
        HStack(spacing: 12) {
            GlassPanel { cause }
            GlassPanel { effects }.frame(width: side)
        }
    }

    private var cause: some View {
        VStack(alignment: .leading, spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    HStack(spacing: 13) {
                        ProblemIcon(problem: problem, network: window.store.network(problem.object.name)?.kind)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(words.headline).font(.system(size: 17, weight: .semibold)).lineLimit(2).truncationMode(.middle)
                                .fixedSize(horizontal: false, vertical: true).help(words.headline)
                            Text(words.full(Date())).foregroundStyle(OverviewCaption()).monospacedDigit()
                        }
                    }
                    if let curve = detail?.curve, let first = curve.points.first, let last = curve.points.last,
                       curve.points.contains(where: { $0.medianMs != nil }) {
                        let end = last.startMs + last.durationMs
                        VStack(alignment: .leading, spacing: 9) {
                            PanelTitle(curve.leg.title)
                            MeasureCurve(curve: curve, range: first.startMs..<max(first.startMs + 1, end),
                                         stretch: problem.startedMs..<max(problem.startedMs + 1, problem.lastMs), live: problem.endedMs == nil)
                                .frame(height: 118)
                        }
                    }
                    let measures = problem.shownMeasures
                    if !measures.isEmpty {
                        let scale = MeasureMeter.scale(measures.map(\.time))
                        HStack(alignment: .top, spacing: 24) {
                            ForEach(Array(measures.enumerated()), id: \.offset) { _, measure in reading(measure, scale: scale) }
                        }
                    }
                    if !words.facts.isEmpty { facts }
                }
                .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 20).padding(.top, 18).padding(.bottom, 12)
            }.scrollBounceBehavior(.basedOnSize)
            if problem.endedMs == nil, problem.object.kind == .node {
                FlowLayout(spacing: 8, lineSpacing: 7) {
                    TestNodes(store: window.store, tags: window.subjects.candidates(besides: problem.object.name))
                    SwitchAway(window: window, from: problem.object.name)
                    TestResult(store: window.store, tag: problem.object.name)
                }
                    .padding(.horizontal, 20).padding(.bottom, 16)
            }
        }.font(.system(size: 12.5)).lineLimit(1)
    }

    private func reading(_ measure: InsightProblemMeasure, scale: Double) -> some View {
        let name = measure.leg == .node ? measure.outbound ?? measure.leg.title : measure.leg.title
        return VStack(alignment: .leading, spacing: 4) {
            if measure.leg == .node, let outbound = measure.outbound {
                Button { window.choose([LinkPoint(.exit(outbound), window.store.outboundName(outbound))]) } label: { Text(name).contentShape(Rectangle()) }
                    .buttonStyle(.plain).foregroundStyle(OverviewCaption()).truncationMode(.middle).help(name)
            } else {
                Text(name).foregroundStyle(OverviewCaption())
            }
            Milliseconds(value: measure.time.nowMs, size: 19, weight: .semibold)
            MeasureMeter(time: measure.time, scale: scale, slow: measure.slow == true)
        }.frame(maxWidth: 200, alignment: .leading)
    }

    private static let label = NSFont.systemFont(ofSize: 12.5)

    private var facts: some View {
        let widest = words.facts.map { ($0.label as NSString).size(withAttributes: [.font: Self.label]).width }.max() ?? 0
        return Grid(alignment: .leading, horizontalSpacing: 18, verticalSpacing: 9) {
            ForEach(words.facts) { fact in
                GridRow {
                    Text(fact.label).foregroundStyle(OverviewCaption()).truncationMode(.middle).frame(width: min(160, ceil(widest) + 1), alignment: .leading).help(fact.label)
                    Text(fact.value).foregroundStyle(fact.bad ? Theme.danger : Theme.t1).truncationMode(.middle).monospacedDigit().help(fact.value)
                }
            }
        }
    }

    private var effects: some View {
        VStack(alignment: .leading, spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    let sites = problem.sites ?? []
                    if !sites.isEmpty {
                        let scale = MeasureMeter.scale(sites.map(\.response))
                        PanelTitle(problem.sitesTitle)
                            .padding(.horizontal, 10).padding(.bottom, 5)
                        ForEach(sites, id: \.site.key) { site($0, scale: width > 640 ? scale : nil) }
                        if problem.sitesTotal > sites.count {
                            Text(L("还有 %@ 个", problem.sitesTotal - UInt64(sites.count))).foregroundStyle(OverviewCaption()).padding(.horizontal, 10).padding(.top, 5)
                        }
                    }
                    if let apps = problem.apps, !apps.isEmpty {
                        PanelTitle(L("当时在用网的应用")).padding(.horizontal, 10).padding(.top, sites.isEmpty ? 0 : 16).padding(.bottom, 5)
                        ForEach(apps, id: \.key) { app($0) }
                    }
                    if sites.isEmpty, problem.apps?.isEmpty != false { Text(L("没有网站受影响")).foregroundStyle(OverviewCaption()).padding(.horizontal, 10) }
                }.frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 8).padding(.top, 16).padding(.bottom, 8)
            }.scrollBounceBehavior(.basedOnSize)
            if window.discovery.kept > 0 {
                Theme.line.frame(height: 0.5).padding(.horizontal, 18)
                Button { Task { await window.showConnections(of: problem) } } label: {
                    HStack {
                        Text(InsightMode.links.title)
                        Spacer()
                        Text(L("%@ 条", window.discovery.kept)).foregroundStyle(OverviewCaption()).monospacedDigit()
                        Image(systemName: "chevron.forward").font(.system(size: 10, weight: .semibold)).foregroundStyle(OverviewCaption())
                    }.padding(.horizontal, 10).frame(height: 34).contentShape(Rectangle())
                }.buttonStyle(OverviewButtonStyle(horizontalInset: 0)).padding(.horizontal, 8).padding(.vertical, 5)
            }
        }.font(.system(size: 12.5)).lineLimit(1)
    }

    private func site(_ item: InsightProblemSite, scale: Double?) -> some View {
        let point = LinkPoint(site: item.site)
        return Button { window.choose([point]) } label: {
            HStack(spacing: 10) {
                LinkIdentity(point: point, size: 24)
                Text(point.title).truncationMode(.middle)
                Spacer(minLength: 0)
                if item.condition == .failing {
                    Text(L("%@ / %@ 条失败", item.failed, item.flows)).foregroundStyle(Theme.danger).monospacedDigit().fixedSize()
                } else if item.condition != .fine {
                    Milliseconds(value: item.response.nowMs)
                    if let scale { MeasureMeter(time: item.response, scale: scale, slow: true).frame(width: 58) }
                }
            }.padding(.horizontal, 10).frame(height: 35).contentShape(Rectangle())
        }.buttonStyle(OverviewButtonStyle(horizontalInset: 0)).help(point.title)
    }

    private func app(_ item: InsightAppBytes) -> some View {
        let origin = window.discovery.origin(item)
        let name = InsightConnections.name(origin, appName: { AppIdentities.shared.identity($0)?.name })
        let point = LinkPoint(.source(origin.kind.rawValue, origin.key), name)
        return Button { window.choose([point]) } label: {
            HStack(spacing: 10) {
                LinkIdentity(point: point, size: 24)
                Text(name).truncationMode(.middle)
                Spacer(minLength: 0)
                Text(Format.bytes(Double(item.downloadedBytes &+ item.uploadedBytes))).foregroundStyle(OverviewCaption()).monospacedDigit().fixedSize()
            }.padding(.horizontal, 10).frame(height: 35).contentShape(Rectangle())
        }.buttonStyle(OverviewButtonStyle(horizontalInset: 0)).help(name)
    }
}
