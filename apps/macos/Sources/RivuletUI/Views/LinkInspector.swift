import RivuletControl
import SwiftUI

/// The chosen record, and the one it is compared with beside it.
struct LinkInspector: View {
    typealias Capture = LinkInvestigation.Capture
    let window: WindowModel
    let model: FlowGroupsModel
    let state: LinkInvestigation
    let primary: Capture
    let comparison: Capture?
    let reply: LinkTrace?
    let at: UInt64
    let preview: (LinkTrace) -> Void
    @State private var position = ScrollPosition(edge: .top)
    @State private var details = false
    @State private var checkingRule = false

    private var current: Capture { comparison ?? primary }
    private var pinned: Bool { state.scenes.contains { $0.id == primary.id } }

    private var facts: LinkFacts {
        LinkFacts(primary, comparison: comparison, network: window.store.networkName, rule: model.rule)
    }

    var body: some View {
        GeometryReader { area in
            let compact = area.size.width < (comparison == nil ? 720 : 875)
            VStack(spacing: 0) {
                HStack(spacing: 13) {
                    summary(primary, compact: compact)
                    if let comparison {
                        Divider().frame(height: 30)
                        summary(comparison, compact: compact)
                    }
                    actions(compact: compact)
                }
                .padding(.top, 12).padding(.bottom, 9).padding(.horizontal, 16)
                ScrollView {
                    VStack(alignment: .leading, spacing: 8) {
                        if state.evidenceTitle == nil, let problem = window.discovery.listed.first(where: { $0.covers(current.trace) }) {
                            let words = window.store.words(problem)
                            Button { window.show(problem) } label: {
                                HStack(spacing: 6) {
                                    ProblemMark(words: words)
                                    Text(words.title)
                                    Text(words.full(Date())).foregroundStyle(Theme.t3)
                                }
                            }.buttonStyle(.link)
                        }
                        errors
                        measurements(width: area.size.width)
                    }
                    .padding(.horizontal, 14).padding(.bottom, 12)
                }
                .scrollBounceBehavior(.basedOnSize)
                .scrollPosition($position)
                .onChange(of: current.id) { position.scrollTo(edge: .top) }
            }
        }
        .font(.system(size: 12.5)).monospacedDigit()
        .background(Theme.page)
        .overlay(alignment: .top) { Divider() }
    }

    private func summary(_ item: Capture, compact: Bool) -> some View {
        let trace = item.trace
        let row = trace.row
        let target = row.targetAddress ?? trace.host.title
        return HStack(spacing: 9) {
            if !compact || comparison == nil {
                LinkIdentity(point: trace.source, size: 33)
            }
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 7) {
                    if state.reference != nil {
                        Text(item.id == primary.id ? L("参照") : L("所选"))
                            .font(.system(size: 11, weight: .medium))
                            .foregroundStyle(item.id == primary.id ? Theme.t3 : Theme.accentText)
                            .help(LinkFacts.clock(item.at))
                    }
                    Text(trace.source.title).font(.system(size: 14, weight: .semibold))
                        .contextMenu { pointMenu(trace.source) }
                    Text("#" + String(row.id)).font(.system(size: 11.5)).foregroundStyle(Theme.t3)
                    if !compact || comparison == nil {
                        LinkStatus(trace: trace.judged(by: window.discovery.troubles)).font(.system(size: 12)).padding(.leading, 3)
                    }
                }
                HStack(spacing: 7) {
                    LinkProtocol(row: row)
                    Text(target).textSelection(.enabled).foregroundStyle(Theme.t2)
                        .help(target).contextMenu { pointMenu(trace.host) }
                }
            }
        }
        .lineLimit(1).truncationMode(.middle)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder private var errors: some View {
        if Self.raw(primary) != nil || comparison.flatMap(Self.raw) != nil {
            HStack(alignment: .top, spacing: 12) {
                error(primary)
                if let comparison { error(comparison) }
            }
        }
    }

    /// The kernel's own words. One that went on over TCP has nothing to look into.
    private static func raw(_ capture: Capture) -> String? {
        capture.trace.row.disconnect
    }

    private func error(_ capture: Capture) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            if let raw = Self.raw(capture) {
                Image(systemName: "exclamationmark.circle.fill")
                    .foregroundStyle(InsightConnections.failed(capture.trace.row) ? Theme.danger : Theme.t3)
                Text(raw).font(.system(size: 11.5, design: .monospaced))
                    .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
            }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }

    private func measurements(width: CGFloat) -> some View {
        let size = comparison == nil ? (width >= 830 ? 4 : width >= 665 ? 3 : 2) : (width >= 736 ? 2 : 1)
        var sections = facts.sections
        let timed = sections.contains { $0.kind == .stages }
        if comparison != nil && size == 1, sections.count > 1 { sections.swapAt(0, 1) }
        return LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 9, alignment: .topLeading),
                                        count: min(size, timed ? 4 : 3)), spacing: 9) {
            ForEach(sections) { part in
                section(part.kind.rawValue) { ForEach(part.fields) { field($0) } }
            }
        }
    }

    private func section<Content: View>(_ name: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Text(name).fontWeight(.medium)
                    .frame(width: 65, alignment: .leading)
                if let comparison {
                    Text(L("参照  #") + String(primary.trace.row.id)).frame(maxWidth: .infinity, alignment: .leading)
                    Text(L("所选  #") + String(comparison.trace.row.id)).frame(maxWidth: .infinity, alignment: .leading)
                }
            }.font(.system(size: 11.5)).foregroundStyle(Theme.t3).padding(.bottom, 3)
            content()
        }
        .padding(.horizontal, 10).padding(.vertical, 9)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(Theme.raised, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Theme.line, lineWidth: 0.5).allowsHitTesting(false))
    }

    @ViewBuilder private func pointMenu(_ point: LinkPoint) -> some View {
        Button(L("只看相关连接"), systemImage: "line.3.horizontal.decrease.circle") { state.narrow(to: point) }
        LinkPinButton(state: state, points: [point])
        Button(L("拷贝名称"), systemImage: "doc.on.doc") { copy([point.title]) }
    }

    private func field(_ item: LinkFacts.Field) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Text(item.title).foregroundStyle(Theme.t3).frame(width: 65, alignment: .leading)
            reading(item.value, address: item.address).frame(maxWidth: .infinity, alignment: .leading)
            if comparison != nil {
                reading(item.other, address: item.address).frame(maxWidth: .infinity, alignment: .leading)
                    .foregroundStyle(item.changed ? Theme.accentText : Theme.t1)
                    .fontWeight(item.changed ? .medium : .regular)
            }
        }
    }

    @ViewBuilder private func reading(_ value: LinkFacts.Field.Value?, address: Bool) -> some View {
        switch value {
        case .point(let point):
            Menu {
                pointMenu(point)
            } label: {
                HStack(spacing: 4) {
                    Text(point.title).fixedSize(horizontal: false, vertical: true)
                    Image(systemName: "chevron.down").font(.system(size: 8)).foregroundStyle(Theme.t3)
                }
            }.buttonStyle(.plain).menuStyle(.button).menuIndicator(.hidden).help(point.title)
        case .text(let text):
            Text(text).textSelection(.enabled)
                .lineLimit(address ? 1 : nil).minimumScaleFactor(address ? 0.88 : 1)
                .truncationMode(.middle).help(text)
                .fixedSize(horizontal: false, vertical: true)
        case nil: Text("—")
        }
    }

    private func actions(compact: Bool) -> some View {
        let trace = current.trace
        return HStack(spacing: 8) {
            if state.reference != nil {
                Button(L("结束对照")) { state.finishComparison() }.buttonStyle(.link)
            } else {
                Button { state.toggleScene(primary) } label: {
                    Label(pinned ? L("取消固定") : L("固定此连接"), systemImage: pinned ? "pin.fill" : "pin")
                }.buttonStyle(.plain).foregroundStyle(Theme.accentText).help(pinned ? L("取消固定") : L("固定此连接"))
            }
            if comparison == nil, let reply {
                Button { state.compare(to: reply, at: at) } label: {
                    if compact { Image(systemName: "rectangle.split.2x1") }
                    else { Text(L("对照同目标")) }
                }.accessibilityLabel(L("对照同目标"))
                    .help(L("同网络、主机、端口和传输协议，最近收到首字节的另一条连接"))
            } else if state.reference != nil && comparison == nil {
                Button(L("只看同目标")) { state.narrow(to: primary.trace.host) }
            }
            Button { details = true } label: {
                if compact { Image(systemName: "info.circle") }
                else { Text(L("完整记录")) }
            }.accessibilityLabel(L("完整记录")).help(L("完整记录"))
                .popover(isPresented: $details) {
                    let date = Date(timeIntervalSince1970: Double(current.at) / 1000)
                    ScrollView {
                        FlowSheetView(sheet: model.sheet(trace.row, outbounds: window.outbounds, now: date),
                                      origin: trace.row.origin, target: trace.row.target)
                    }.frame(width: 398, height: 436)
                }
            Menu {
                Button(L("看这个网站")) { state.follow([trace.site]) }
                Button(L("核对规则")) { checkingRule = true }
                if trace.status != .rejected && !model.flows.store.followed { Button(L("改道预览")) { preview(trace) } }
                Divider()
                LinkPinButton(state: state, points: [trace.source])
                Button(state.scenes.contains { $0.id == current.id } ? L("取消固定连接") : L("固定此连接")) {
                    state.toggleScene(current)
                }
                Divider()
                FlowActions(model: model.flows, row: trace.row, live: state.paused == nil && state.inspected != nil)
            } label: { Image(systemName: "ellipsis.circle") }
            .menuStyle(.button).menuIndicator(.hidden).accessibilityLabel(L("连接操作"))
            .popover(isPresented: $checkingRule) {
                LinkRuleCheck(window: window, model: model, trace: trace).id(trace.id)
            }
            Button { state.closeInspector() } label: {
                Image(systemName: "xmark.circle.fill").symbolRenderingMode(.hierarchical).font(.system(size: 16))
                    .frame(width: 20, height: 24)
            }.buttonStyle(.plain).foregroundStyle(.secondary).accessibilityLabel(L("关闭详情")).help(L("关闭详情"))
        }.controlSize(.small).lineLimit(1).fixedSize()
    }
}
