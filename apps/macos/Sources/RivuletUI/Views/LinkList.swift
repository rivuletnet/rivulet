import RivuletControl
import SwiftUI

/// Reading a record never changes the query. Only explicit commands filter the list.
struct LinkList: View {
    let window: WindowModel
    let state: LinkInvestigation
    let board: LinkBoard
    private var model: FlowGroupsModel { board.model }

    var body: some View {
        GeometryReader { geo in
            if board.first == nil {
                empty.frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                let columns = LinkColumns(width: geo.size.width, state: state)
                VStack(spacing: 0) {
                    LinkColumnTitles(columns: columns, state: state)
                    LinkTable(window: window, state: state, board: board, columns: columns)
                }
            }
        }
        .background(Color(nsColor: .textBackgroundColor))
    }

    @ViewBuilder private var empty: some View {
        if !board.loaded && state.paused == nil {
            // The bar above says so when there is no kernel to ask.
            if window.store.status.isOpen { ProgressView().controlSize(.small) } else { Color.clear }
        } else {
            VStack(spacing: 7) {
                Text(model.flows.unavailable ?? (state.restricted ? L("没有匹配的连接") : L("这段时间没有连接"))).foregroundStyle(Theme.t3)
                if let host = LinkInvestigation.host(in: state.search) {
                    Button(L("测一下 ") + host) { window.examine(host) }.buttonStyle(.link)
                }
                if state.restricted { Button(L("清除筛选")) { state.follow([]) }.buttonStyle(.link) }
            }.font(.callout)
        }
    }
}

/// What can be done with a connection of the list.
struct LinkMenu: View {
    let state: LinkInvestigation
    let model: FlowGroupsModel
    let trace: LinkTrace
    let at: UInt64

    var body: some View {
        let pinned = state.scenes.contains { $0.id == trace.id }
        Button(pinned ? L("取消固定连接") : L("固定此连接"), systemImage: pinned ? "pin.slash" : "pin") {
            state.toggleScene(.init(trace: trace, at: at))
        }
        Divider()
        Menu(L("只看相关连接"), systemImage: "line.3.horizontal.decrease.circle") {
            ForEach(Array(trace.path.enumerated()), id: \.offset) { _, point in
                Button { state.narrow(to: point) } label: { point.menuLabel }
            }
        }
        Menu(L("固定对象"), systemImage: "pin") {
            ForEach(Array(trace.path.enumerated()), id: \.offset) { _, point in
                Toggle(isOn: Binding(
                    get: { state.watches([point]) },
                    set: { if state.watches([point]) != $0 { state.toggleWatch([point]) } }
                )) { point.menuLabel }
            }
        }
        Divider()
        FlowActions(model: model.flows, row: trace.row, live: state.paused == nil)
    }
}

private extension LinkPoint {
    @MainActor var menuLabel: some View {
        Label(menu: id.axis.label + " · " + MenuText.fitting(title), LinkIdentity.glyph(self))
            .help(title)
    }
}

/// What can be done to one connection, from its context menu.
struct FlowActions: View {
    let model: ConnectionsModel
    let row: FlowRow
    var live = true

    var body: some View {
        if let target = row.targetAddress {
            Button(L("拷贝目标"), systemImage: "doc.on.doc") { copy([target]) }
            if row.kind != .rejected && !model.store.followed {
                Button(L("更改走向…"), systemImage: "arrow.triangle.branch") { model.beginReroute(row) }
            }
        }
        if live && row.kind == .active {
            Divider()
            Button(L("关闭连接"), systemImage: "xmark.circle", role: .destructive) { model.close([row]) }
        }
    }
}
