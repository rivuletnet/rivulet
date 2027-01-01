import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// How an app, a site or an outbound is doing, and what can be done about it.
struct SubjectPage: View {
    let window: WindowModel
    let point: LinkPoint

    var body: some View {
        Group {
            if let board = window.keptBoard { SubjectContent(window: window, point: point, board: board) } else { Color.clear }
        }
        .workspacePage()
        .navigationTitle(LinkInvestigation.IndexAxis.allCases.first { $0.axis == point.id.axis }?.title ?? "").navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu(phoneText("Actions"), systemImage: "ellipsis") {
                    LinkPinButton(state: window.links, points: [point])
                    if let board = window.keptBoard { RerouteSiteButton(flows: board.model.flows, point: point) }
                    Button(phoneText("Copy name"), systemImage: "doc.on.doc") { copy([point.title]) }
                }
            }
        }
    }
}

private struct SubjectContent: View {
    let window: WindowModel
    let point: LinkPoint
    let board: LinkBoard

    private var report: SubjectReport { window.subjects }

    var body: some View {
        let listing = board.listing
        let question = SubjectReport.Question(key: point.id, network: listing.model.network)
        let live = listing.live(point.id, window.links)
        let answer = report.answer(question)?.going(by: live).tested(by: window.diagnose)
        ScrollView {
            VStack(alignment: .leading, spacing: 24) {
                VStack(alignment: .leading, spacing: 16) {
                    head(answer?.named(point) ?? point, window.status(answer, live: live))
                    if let answer {
                        SubjectActions(window: window, model: listing.model, answer: answer, live: live).pageActions()
                    }
                }
                SubjectFacts(facts: window.facts(answer, live: live, model: listing.model)).font(.subheadline).lineLimit(1)
                if let answer {
                    if answer.hasMiddle { middle(answer, live: live) }
                    if case .site(let detail) = answer { SubjectWays(window: window, detail: detail) }
                    else { SubjectSitesPart(window: window, answer: answer, live: live) }
                } else if !report.empty {
                    ProgressView().frame(maxWidth: .infinity)
                }
                LinksRow(count: live.total) { window.showConnections(through: point) }
            }
            .padding(.horizontal, 20).padding(.top, 14).padding(.bottom, 28)
            .frame(maxWidth: 820, alignment: .leading).frame(maxWidth: .infinity)
        }
        .defaultScrollAnchor(Screenshot.atBottom("object") ? .bottom : nil)
        .task(id: question) { await report.read(question) }
        .task(id: window.store.turns) { await report.turned() }
    }

    private func head(_ point: LinkPoint, _ status: SubjectStatus?) -> some View {
        PageHead(title: point.title) { SubjectIcon(point: point, size: 44) } note: {
            if let status {
                if status.leads {
                    Button {
                        if let problem = status.problem { window.show(problem) } else { window.showConnections(through: point, failed: true) }
                    } label: {
                        HStack(spacing: 4) {
                            Text(status.text).lineLimit(2)
                            Image(systemName: "chevron.right").font(.caption.weight(.semibold))
                        }.foregroundStyle(ProblemMark.color(status.tone)).contentShape(Rectangle().inset(by: -8))
                    }.buttonStyle(.plain).accessibilityIdentifier("subject-status")
                } else {
                    Text(status.text).foregroundStyle(ProblemMark.color(status.tone))
                }
            }
        }
    }

    private func middle(_ answer: SubjectReport.Answer, live: SubjectLive) -> some View {
        SubjectMiddle(window: window, answer: answer, live: live).font(.subheadline)
            .frame(height: Self.tall(answer) ? 170 : nil, alignment: .top)
            // Larger, the words would leave no room to what is drawn.
            .dynamicTypeSize(...DynamicTypeSize.accessibility1)
    }

    /// What is drawn over time takes the height it is given.
    private static func tall(_ answer: SubjectReport.Answer) -> Bool {
        switch answer {
        case .site: false
        case .exit(_, let curve, _): curve?.points.contains { $0.medianMs != nil } == true
        case .app: true
        }
    }
}

/// The site through each outbound: the current one, then those it could take.
private struct SubjectWays: View {
    let window: WindowModel
    let detail: InsightSiteDetail
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let ways = detail.outbounds, scale = MeasureMeter.scale(ways.map(\.response))
        VStack(alignment: .leading, spacing: 0) {
            PartTitle(phoneText("By exit"))
            ForEach(ways, id: \.outbound) { way in
                let current = way.current == true, name = window.store.outboundName(way.outbound)
                Button { window.choose([LinkPoint(.exit(way.outbound), name)]) } label: {
                    VStack(spacing: 5) {
                        SideBySide(spacing: 8) {
                            Text(name).font(.body.weight(current ? .semibold : .regular)).foregroundStyle(Theme.t1).nameLines(typeSize)
                            if current { Text(phoneText("Current")).font(.footnote).foregroundStyle(Theme.t3).fixedSize() }
                            if way.condition != .fine, !current { ConditionMark(condition: way.condition, axis: .exit) }
                            if !typeSize.isAccessibilitySize { Spacer(minLength: 0) }
                            Milliseconds(value: way.response.nowMs, size: 16, style: .body)
                        }.frame(maxWidth: .infinity, alignment: .leading)
                        if way.response.nowMs != nil { MeasureMeter(time: way.response, scale: scale, slow: detail.isSlow(way)) }
                    }
                    .padding(.vertical, 9).frame(minHeight: 48).partRow(last: way.outbound == ways.last?.outbound).contentShape(Rectangle())
                }.buttonStyle(ListRowStyle()).accessibilityIdentifier("name-row")
            }
        }
    }
}

/// The sites an app went to or that went through an outbound.
private struct SubjectSitesPart: View {
    let window: WindowModel
    let answer: SubjectReport.Answer
    let live: SubjectLive

    var body: some View {
        let rows = SubjectSite.of(answer, live: live)
        LazyVStack(alignment: .leading, spacing: 0) {
            PartTitle(SubjectSite.title(answer))
            if rows.isEmpty { Text(phoneText("No data")).font(.subheadline).foregroundStyle(Theme.t3).frame(minHeight: 44) }
            ForEach(rows) { row in
                let point = LinkPoint(site: row.site)
                NameRow(window: window, point: point, last: row.id == rows.last?.id) {
                    HStack(spacing: 10) {
                        if let live = row.live, row.condition == .fine {
                            TroubledCount(hosts: live.troubled)
                        } else if row.condition != .fine {
                            Text(row.condition.said(of: .site)).foregroundStyle(row.condition == .failing ? Theme.danger : Theme.reject)
                        }
                        Text(row.bytes.map { Format.bytes(Double($0)) } ?? row.time.map { Format.ms($0) } ?? "—").foregroundStyle(Theme.t3)
                    }
                }
            }
        }
    }
}
