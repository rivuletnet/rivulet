import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// The connection a list has open: what it took and what it cost, or two records of the
/// same target beside each other.
struct LinkPage: View {
    let window: WindowModel
    let state: LinkInvestigation
    let board: LinkBoard
    let place: LeftPlace
    @State private var record = false
    @State private var rule = false

    private var model: FlowGroupsModel { board.model }

    var body: some View {
        // The list it came from also finds the connection to compare with.
        let listing = board.listing
        ScrollView {
            if let primary = state.primary {
                content(primary, comparison: state.reference != nil ? state.inspected : nil, listing: listing)
            }
        }
        .defaultScrollAnchor(Screenshot.atBottom("detail") ? .bottom : nil)
        .returns(to: place)
        .workspacePage()
        .navigationTitle(phoneText("Connection")).navigationBarTitleDisplayMode(.inline)
        .toolbar { if let current = state.inspected ?? state.reference { menu(current.trace) } }
        .task(id: state.inspected?.id) {
            guard let row = state.inspected?.trace.row else { return }
            if Screenshot.reroute, model.flows.reroute == nil, row.kind != .rejected { model.flows.beginReroute(row) }
            guard state.paused == nil, row.kind == .active else { return }
            await model.flows.loadTiming(row)
        }
        .sheet(isPresented: $record) { sheet(phoneText("Full record")) { trace in
            FlowSheetView(sheet: model.sheet(trace.row, outbounds: window.outbounds), origin: nil, target: trace.row.target)
        } }
        .sheet(isPresented: $rule) { sheet(phoneText("Check rules")) { trace in
            LinkRuleCheck(window: window, model: model, trace: trace).id(trace.id)
        } }
    }

    private func sheet(_ title: String, @ViewBuilder content: @escaping (LinkTrace) -> some View) -> some View {
        NavigationStack {
            ScrollView {
                if let trace = (state.inspected ?? state.reference)?.trace { content(trace).frame(maxWidth: .infinity, alignment: .leading) }
            }
            .navigationTitle(title).navigationBarTitleDisplayMode(.inline)
            .toolbar { SheetDone() }
        }
        .presentationDetents([.medium, .large])
    }

    private func menu(_ trace: LinkTrace) -> some ToolbarContent {
        ToolbarItem(placement: .topBarTrailing) {
            Menu(phoneText("Connection actions"), systemImage: "ellipsis") {
                LinkActions(window: window, state: state, model: model, trace: trace)
                Divider()
                Button { rule = true } label: { Label(menu: phoneText("Check rules"), .rule) }
                Button(phoneText("Full record"), systemImage: "info.circle") { record = true }
            }
        }
    }

    private func content(_ primary: LinkInvestigation.Capture, comparison: LinkInvestigation.Capture?, listing: LinkListing) -> some View {
        let facts = LinkFacts(primary, comparison: comparison, network: window.store.networkName, rule: model.rule)
        let current = comparison ?? primary
        return VStack(alignment: .leading, spacing: 26) {
            header(current)
            if comparison != nil {
                HStack {
                    Text(phoneText("Compare with #\(String(primary.trace.row.id))")).foregroundStyle(Theme.t2)
                    Spacer()
                    Button(phoneText("End comparison")) { state.finishComparison() }
                }
                .font(.subheadline.monospacedDigit())
            } else if let reply = listing.pool.reply {
                Button {
                    state.compare(to: reply, at: listing.frame.end)
                } label: { Label(phoneText("Compare same destination"), systemImage: "rectangle.split.2x1") }
            }
            ForEach(facts.sections) { section in
                VStack(alignment: .leading, spacing: 0) {
                    HStack {
                        Text(sectionTitle(section.kind)).font(.headline).foregroundStyle(Theme.t1)
                        Spacer(minLength: 8)
                        if comparison != nil {
                            columns { Text("#\(primary.trace.row.id)") } other: { Text("#\(comparison?.trace.row.id ?? 0)") }
                                .font(.caption.monospacedDigit()).foregroundStyle(Theme.t3)
                        }
                    }
                    .padding(.bottom, 6)
                    ForEach(section.fields) { field in
                        LinkFieldRow(window: window, state: state, field: field, compared: comparison != nil)
                    }
                }
            }
        }
        .font(.subheadline)
        .padding(.horizontal, 20).padding(.top, 14).padding(.bottom, 28)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func sectionTitle(_ kind: LinkFacts.Section.Kind) -> String {
        switch kind {
        case .route: phoneText("Actual route")
        case .metrics: phoneText("This connection")
        case .stages: phoneText("Stages and transfer")
        case .addresses: phoneText("Network and addresses")
        }
    }

    private func header(_ item: LinkInvestigation.Capture) -> some View {
        let trace = item.trace
        return VStack(alignment: .leading, spacing: 8) {
            Text(trace.row.targetAddress ?? trace.host.title).font(.title3.weight(.semibold)).foregroundStyle(Theme.t1)
                .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 10) {
                LinkStatus(trace: trace.judged(by: window.discovery.troubles))
                LinkProtocol(row: trace.row)
                Text("#" + String(trace.row.id)).foregroundStyle(Theme.t3).monospacedDigit()
            }
            if let raw = trace.row.disconnect {
                Text(raw).font(.system(.caption, design: .monospaced)).foregroundStyle(Theme.t2)
                    .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

/// Two readings of the same width, at the end of a line.
@MainActor private func columns(@ViewBuilder _ value: () -> some View, @ViewBuilder other: () -> some View) -> some View {
    HStack(alignment: .firstTextBaseline, spacing: 12) {
        value().frame(maxWidth: .infinity, alignment: .trailing)
        other().frame(maxWidth: .infinity, alignment: .trailing)
    }
    .containerRelativeFrame(.horizontal) { width, _ in max(180, (width - 40) * 0.7) }
}

private struct LinkFieldRow: View {
    let window: WindowModel
    let state: LinkInvestigation
    let field: LinkFacts.Field
    let compared: Bool
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let layout = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 3)) : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 16))
        layout {
            Text(field.title).foregroundStyle(Theme.t3).fixedSize()
            if !typeSize.isAccessibilitySize { Spacer(minLength: 0) }
            if compared {
                columns { reading(field.value) } other: {
                    reading(field.other).foregroundStyle(field.changed ? Theme.accentText : Theme.t1).fontWeight(field.changed ? .medium : .regular)
                }
            } else {
                reading(field.value)
            }
        }
        .multilineTextAlignment(typeSize.isAccessibilitySize ? .leading : .trailing).monospacedDigit()
        .frame(maxWidth: .infinity, minHeight: 40, alignment: .leading)
        .overlay(alignment: .bottom) { Theme.line.frame(height: 0.5) }
    }

    @ViewBuilder private func reading(_ value: LinkFacts.Field.Value?) -> some View {
        switch value {
        case .point(let point) where [.source, .site, .exit].contains(point.id.axis):
            Button { window.choose([point]) } label: {
                HStack(spacing: 5) {
                    Text(point.title)
                    if !compared { Image(systemName: "chevron.right").font(.caption2.weight(.semibold)).foregroundStyle(Theme.t4) }
                }.contentShape(Rectangle())
            }.buttonStyle(.plain)
        case .point(let point):
            Menu {
                Button(phoneText("Show related connections only"), systemImage: "line.3.horizontal.decrease") { window.narrow(state, to: point) }
                LinkPinButton(state: window.links, points: [point])
                Button(phoneText("Copy name"), systemImage: "doc.on.doc") { copy([point.title]) }
            } label: {
                HStack(spacing: 5) {
                    Text(point.title)
                    if !compared { Image(systemName: "chevron.up.chevron.down").font(.caption2).foregroundStyle(Theme.t4) }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
        case .text(let text): Text(text).textSelection(.enabled)
        case nil: Text("—").foregroundStyle(Theme.t4)
        }
    }
}
