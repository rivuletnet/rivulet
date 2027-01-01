import RivuletControl
import SwiftUI

/// Below the list: how the app, site or outbound chosen on the left is doing, and what can
/// be done about it. A connection chosen in the list takes its place until it is closed.
struct SubjectPanel: View {
    let window: WindowModel
    let state: LinkInvestigation
    let board: LinkBoard
    let point: LinkPoint

    private var report: SubjectReport { window.subjects }
    private var store: KernelStore { window.store }

    var body: some View {
        let listing = board.listing
        let question = SubjectReport.Question(key: point.id, network: listing.model.network)
        let live = listing.live(point.id, state)
        let answer = report.answer(question)?.going(by: live).tested(by: window.diagnose)
        SubjectColumns {
            SubjectIdentity(point: answer?.named(point) ?? point, status: window.status(answer, live: live), facts: window.facts(answer, live: live, model: listing.model)) { status in
                if let problem = status.problem { window.show(problem) } else { state.selectStatus(.failed) }
            }
        } middle: {
            if let answer {
                // Only an app's hours are kept, not a system process's.
                if answer.hasMiddle { SubjectMiddle(window: window, answer: answer, live: live) }
                else { SubjectSites(answer: answer, live: live, state: state) }
            } else if !report.empty {
                ProgressView().controlSize(.small).frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        } side: {
            switch answer {
            case .site(let detail): SiteWays(window: window, detail: detail)
            case let answer?: if answer.hasMiddle { SubjectSites(answer: answer, live: live, state: state) }
            case nil: EmptyView()
            }
        } actions: {
            if let answer { SubjectActions(window: window, model: listing.model, answer: answer, live: live) }
        }
        .overlay(alignment: .topTrailing) {
            Button { state.dismissSubject() } label: {
                Image(systemName: "xmark").font(.system(size: 11, weight: .semibold)).frame(width: 24, height: 24).contentShape(Rectangle())
            }.buttonStyle(.plain).foregroundStyle(Theme.t3).help(L("关闭详情")).accessibilityLabel(L("关闭详情")).padding(8)
        }
        .task(id: question) { await report.read(question) }
        .task(id: store.turns) { await report.turned() }
    }
}

/// Three columns; in a narrow window the last two share one that scrolls. What can be done
/// always shows.
private struct SubjectColumns<Identity: View, Middle: View, Side: View, Actions: View>: View {
    @ViewBuilder let identity: () -> Identity
    @ViewBuilder let middle: () -> Middle
    @ViewBuilder let side: () -> Side
    @ViewBuilder let actions: () -> Actions

    var body: some View {
        GeometryReader { area in
            let width = area.size.width, wide = width > 1_000
            HStack(alignment: .top, spacing: width < 700 ? 16 : 22) {
                identity().frame(width: wide ? 230 : width < 700 ? 172 : 178, alignment: .topLeading)
                if width < 700 {
                    VStack(alignment: .leading, spacing: 8) {
                        ScrollView {
                            VStack(alignment: .leading, spacing: 14) {
                                middle().frame(height: 98, alignment: .top)
                                side()
                            }.frame(maxWidth: .infinity, alignment: .leading)
                        }.scrollBounceBehavior(.basedOnSize)
                        actions()
                    }.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                } else {
                    middle().frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                    VStack(alignment: .leading, spacing: 8) {
                        ScrollView { side().frame(maxWidth: .infinity, alignment: .leading) }.scrollBounceBehavior(.basedOnSize)
                        actions()
                    }.frame(width: wide ? 360 : 270)
                }
            }
            .padding(.horizontal, width < 700 ? 16 : 22).padding(.top, 15).padding(.bottom, 13)
        }
        .font(.system(size: 12)).lineLimit(1)
        .background(Theme.page)
        .overlay(alignment: .top) { Divider() }
    }
}

// MARK: Who it is

private struct SubjectIdentity: View {
    let point: LinkPoint
    let status: SubjectStatus?
    let facts: [SubjectFact]
    let follow: (SubjectStatus) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 11) {
            HStack(spacing: 10) {
                SubjectIcon(point: point, size: 38)
                VStack(alignment: .leading, spacing: 1) {
                    Text(point.title).font(.system(size: 15, weight: .semibold)).minimumScaleFactor(0.8).truncationMode(.middle).help(point.title)
                    if let status {
                        let words = Text(status.text).foregroundStyle(ProblemMark.color(status.tone))
                        if status.leads {
                            Button { follow(status) } label: { words.contentShape(Rectangle()) }.buttonStyle(.plain).help(status.text)
                        } else {
                            words.help(status.text)
                        }
                    }
                }
            }.frame(height: 38)
            SubjectFacts(facts: facts)
        }
    }
}

// MARK: Through what, to where

/// The site through each outbound: the current one, then those it could take.
private struct SiteWays: View {
    let window: WindowModel
    let detail: InsightSiteDetail

    var body: some View {
        let scale = MeasureMeter.scale(detail.outbounds.map(\.response))
        VStack(alignment: .leading, spacing: 0) {
            PanelTitle(L("各出口")).padding(.bottom, 3)
            LazyVStack(spacing: 0) {
                ForEach(detail.outbounds, id: \.outbound) { way in
                    let current = way.current == true, name = window.store.outboundName(way.outbound)
                    Button { window.choose([LinkPoint(.exit(way.outbound), name)]) } label: {
                        HStack(spacing: 8) {
                            Text(name).fontWeight(current ? .semibold : .regular).truncationMode(.middle)
                            if current { Text(L("正在用")).foregroundStyle(Theme.t3).fixedSize() }
                            if way.condition != .fine, !current { ConditionMark(condition: way.condition, axis: .exit) }
                            Spacer(minLength: 0)
                            Milliseconds(value: way.response.nowMs)
                            MeasureMeter(time: way.response, scale: scale, slow: detail.isSlow(way)).frame(width: 72)
                        }.padding(.horizontal, 6).frame(height: 28).contentShape(Rectangle())
                    }.buttonStyle(OverviewButtonStyle(horizontalInset: 0)).help(name).padding(.horizontal, -6)
                }
            }
        }.padding(.trailing, 6)
    }
}

/// Sites an app went to or that went through an outbound. Choosing one narrows the list
/// further; what was chosen stays.
private struct SubjectSites: View {
    let answer: SubjectReport.Answer
    let live: SubjectLive
    let state: LinkInvestigation

    var body: some View {
        let rows = SubjectSite.of(answer, live: live)
        VStack(alignment: .leading, spacing: 0) {
            PanelTitle(SubjectSite.title(answer)).padding(.bottom, 3)
            if rows.isEmpty { Text(L("没有记录")).foregroundStyle(Theme.t3).padding(.top, 4) }
            LazyVStack(spacing: 0) {
                ForEach(rows) { row in
                    let point = LinkPoint(site: row.site)
                    Button {
                        state.axis = .site
                        state.toggle(point)
                    } label: {
                        HStack(spacing: 8) {
                            LinkIdentity(point: point, size: 20)
                            Text(point.title).truncationMode(.middle)
                            Spacer(minLength: 0)
                            if let live = row.live, row.condition == .fine {
                                TroubledCount(hosts: live.troubled)
                            } else if row.condition != .fine {
                                Text(row.condition.said(of: point.id.axis)).foregroundStyle(row.condition == .failing ? Theme.danger : Theme.reject).fixedSize()
                            }
                            Group {
                                if let bytes = row.bytes { Text(Format.bytes(Double(bytes))) }
                                else { Text(row.time.map { Format.ms($0) } ?? "—") }
                            }.monospacedDigit().foregroundStyle(Theme.t3).fixedSize().frame(minWidth: 52, alignment: .trailing)
                        }.padding(.horizontal, 6).frame(height: 28).contentShape(Rectangle())
                    }.buttonStyle(OverviewButtonStyle(horizontalInset: 0)).help(point.title).padding(.horizontal, -6)
                }
            }
        }.padding(.trailing, 6)
    }
}
