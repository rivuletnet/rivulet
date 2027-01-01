import SwiftUI

struct LinkWorkspace: View {
    let window: WindowModel
    let state: LinkInvestigation
    let board: LinkBoard
    @Binding var panelHeight: CGFloat?
    @State private var preview: Impact?
    private var model: FlowGroupsModel { board.model }

    private struct Impact: Identifiable {
        let frame: ConnectionTimeline.Frame
        let row: FlowRow
        var id: FlowRecord { row.record }
    }

    var body: some View {
        GeometryReader { area in
            VStack(spacing: 0) {
                LinkList(window: window, state: state, board: board)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                if state.primary != nil {
                    InsightDrawer(available: area.size.height, height: $panelHeight) {
                        LinkDetails(window: window, state: state, board: board) { trace in
                            preview = Impact(frame: board.listing.frame, row: trace.row)
                        }
                    }
                } else if state.evidenceTitle == nil, let subject = state.subject {
                    InsightDrawer(available: area.size.height, height: $panelHeight) {
                        SubjectPanel(window: window, state: state, board: board, point: subject).id(subject.id)
                    }
                }
                LinkFooter(window: window, state: state, board: board, compact: area.size.width < 600)
            }
        }
        .task(id: state.inspected?.id) {
            guard state.paused == nil, let row = state.inspected?.trace.row, row.kind == .active else { return }
            await model.flows.loadTiming(row)
        }
        .onChange(of: model.scope) { if state.evidenceTitle == nil { state.resetTime(state.period) } }
        .sheet(item: $preview) { request in
            TrackImpactSheet(store: window.store, frame: request.frame, anchor: request.row, bounds: state.period.bounds(request.frame.end))
        }
        .sheet(item: Bindable(model.flows).reroute) { draft in RerouteSheet(model: model.flows, draft: draft) }
    }
}

/// The connection being read, which follows the list.
private struct LinkDetails: View {
    let window: WindowModel
    let state: LinkInvestigation
    let board: LinkBoard
    let preview: (LinkTrace) -> Void

    var body: some View {
        if let primary = state.primary {
            LinkInspector(window: window, model: board.model, state: state, primary: primary,
                          comparison: state.reference != nil ? state.inspected : nil,
                          reply: board.listing.pool.reply, at: board.listing.frame.end, preview: preview)
        }
    }
}

/// Below the list. Dragging its edge changes its height, a double click puts it back.
struct InsightDrawer<Content: View>: View {
    let available: CGFloat
    @Binding var height: CGFloat?
    @ViewBuilder let content: () -> Content
    @GestureState private var resizing: CGFloat = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let limit = max(150, available - 176)
        let base = min(limit, height ?? (available > 750 ? 228 : 196))
        let visible = min(limit, max(150, base - resizing))
        content()
            .frame(height: visible)
            .overlay(alignment: .top) {
                Capsule().fill(.secondary.opacity(0.45)).frame(width: 30, height: 3)
                    .frame(maxWidth: .infinity).frame(height: 10).contentShape(Rectangle())
                    .gesture(DragGesture(minimumDistance: 2, coordinateSpace: .global)
                        .updating($resizing) { drag, value, _ in value = drag.translation.height }
                        .onEnded { drag in height = min(limit, max(150, base - drag.translation.height)) })
                    .onTapGesture(count: 2) { height = nil }
                    .accessibilityLabel(L("详情高度"))
                    .accessibilityAdjustableAction { direction in
                        height = min(limit, max(150, visible + (direction == .increment ? 28 : -28)))
                    }
            }
            .transition(.opacity.combined(with: .offset(y: reduceMotion ? 0 : 5)))
    }
}
