import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// The insight tab: 连接 is about who, 发现 about when. A name leads to its own page from
/// either, over the one it was tapped on.
struct InsightView: View {
    let app: AppModel
    @Environment(\.horizontalSizeClass) private var width

    var body: some View {
        @Bindable var window = app.window
        NavigationStack(path: $window.trail) {
            // In a stack: the bar would make its items anew with each page put straight into the
            // navigation, and the selection could not move across.
            ZStack { root(window) }
                .navigationTitle(window.insightMode.title).navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    // At the start on both, so that it stays under the finger that taps it.
                    ToolbarItem(placement: .topBarLeading) { ModeSwitch(window: window) }.sharedBackgroundVisibility(.hidden)
                    ToolbarItem(placement: .principal) { Color.clear.frame(width: 1, height: 1).accessibilityHidden(true) }.sharedBackgroundVisibility(.hidden)
                }
                .navigationDestination(for: InsightStep.self) { step in
                    InsightStepPage(window: window, step: step).onDisappear { window.disappeared(step) }
                }
        }
        .id(window.trailStack)
        .sheet(isPresented: $window.examining) {
            NavigationStack {
                DiagnosePage(model: window.diagnose).workspacePage()
                    .navigationTitle(Page.diagnose.title).navigationBarTitleDisplayMode(.inline)
                    .toolbar { SheetDone() }
            }
        }
        .sheet(item: Binding(get: { window.connections?.reroute }, set: { window.connections?.reroute = $0 })) { draft in
            if let flows = window.connections { RerouteSheet(model: flows, draft: draft) }
        }
        .onChange(of: width, initial: true) { _, width in window.discovery.narrow = width != .regular }
        .task { await InsightScreenshot.open(window) }
    }

    @ViewBuilder private func root(_ window: WindowModel) -> some View {
        switch window.insightMode {
        case .links:
            if let board = window.keptBoard { LinksPage(window: window, state: window.links, board: board) }
            else { Color.clear.workspacePage() }
        case .discoveries: DiscoveriesPage(window: window, report: window.discovery)
        }
    }
}

/// 连接 or 发现, with how many problems there are now.
private struct ModeSwitch: View {
    let window: WindowModel

    var body: some View {
        WorkspaceSegments(title: Page.insight.title, options: InsightMode.allCases,
                          selection: Binding(get: { window.insightMode }, set: { window.insightMode = $0 })) { mode, active in
            let count = mode == .discoveries ? window.discovery.pressing : 0
            HStack(spacing: 6) {
                Text(mode.title).fontWeight(active ? .semibold : .medium)
                if count > 0 {
                    Text(String(count)).font(.system(size: 11, weight: .semibold)).monospacedDigit().foregroundStyle(Theme.page)
                        .padding(.horizontal, 4).frame(minWidth: 17, minHeight: 17).background(Theme.reject, in: Capsule())
                        .accessibilityLabel(phoneText("\(count) active issues"))
                }
            }.font(.system(size: 15)).frame(minWidth: 68, minHeight: 34).padding(.horizontal, count > 0 ? 6 : 0)
        }
    }
}

private struct InsightStepPage: View {
    let window: WindowModel
    let step: InsightStep
    @State private var place = LeftPlace()

    var body: some View {
        switch step {
        case .problems: ProblemsPage(window: window, report: window.discovery)
        case .problem(let id): ProblemPage(window: window, id: id)
        case .movers(let axis): MoversPage(window: window, report: window.discovery, axis: axis)
        case .subject(let point): SubjectPage(window: window, point: point)
        case .links(let state):
            if let board = window.board(of: state) { LinksPage(window: window, state: state, board: board, pushed: true) }
            else { Color.clear.workspacePage() }
        case .link(let state):
            if let board = window.board(of: state) { LinkPage(window: window, state: state, board: board, place: place) }
            else { Color.clear.workspacePage() }
        }
    }
}

/// `-openObject`, `-openFlow <n>|id:<n>|failed`, `-insightShow`, `-insightScope all`, `-insightQuery` for
/// screenshots (Debug builds only).
@MainActor private enum InsightScreenshot {
    static func open(_ window: WindowModel) async {
        guard Screenshot.openObject != nil || Screenshot.openFlow != nil || Screenshot.insightQuery != nil
            || Screenshot.value("insightShow") != nil || Screenshot.value("insightScope") != nil, window.trail.isEmpty else { return }
        for _ in 0..<40 where !window.discovery.loaded || window.showsConnections && window.board?.listing.pool.visible.isEmpty != false {
            try? await Task.sleep(for: .milliseconds(100))
        }
        if let s = Screenshot.value("insightShow").flatMap(InsightConnections.Show.init(rawValue:)) { window.links.selectStatus(s) }
        if Screenshot.value("insightScope") == "all" { window.flowGroups?.scope = .all }
        if let q = Screenshot.insightQuery { window.links.search = q }
        if let object = Screenshot.openObject {
            let parts = object.split(separator: ":", maxSplits: 1).map(String.init), name = parts.count > 1 ? parts[1] : ""
            switch parts[0] {
            case "problems": window.trail = [.problems]
            case "sites": window.trail = [.movers(.site)]
            case "apps": window.trail = [.movers(.source)]
            case "problem": if let id = UInt64(name) { window.trail = [.problem(id)] }
            case "site": window.choose([LinkPoint(site: SiteKey(key: name))])
            case "exit": window.choose([LinkPoint(.exit(name), window.store.outboundName(name))])
            case "app": window.choose([LinkPoint(.source(FlowOriginKind.app.rawValue, name), name)])
            default: break
            }
        }
        guard let v = Screenshot.openFlow else { return }
        let rows = window.board?.listing.pool.visible ?? []
        let found = v == "failed" ? rows.first { $0.status == .failed }
            : v.hasPrefix("id:") ? UInt64(v.dropFirst(3)).flatMap { id in rows.first { $0.row.id == id } }
            : Int(v).flatMap { n in rows.sorted { $0.row.downloaded + $0.row.uploaded > $1.row.downloaded + $1.row.uploaded }.dropFirst(n - 1).first }
        if let found { window.inspect(found, in: window.links) }
    }
}
