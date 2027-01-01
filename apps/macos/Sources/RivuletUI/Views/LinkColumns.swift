import SwiftUI

/// Only resizing the window or changing the query can change the columns. What a
/// connection moves now stays longest; what the details below also tell goes first.
struct LinkColumns: Equatable {
    enum Field: Hashable {
        case state, source, target, service, rule, exit, down, up, traffic, latency, elapsed, result, number, time

        var alignment: Alignment {
            switch self {
            case .state, .service: .center
            case .down, .up, .traffic, .latency, .elapsed, .number, .time: .trailing
            default: .leading
            }
        }
    }

    struct Column: Identifiable, Equatable {
        let id: Field
        let width: CGFloat
    }

    let fields: [Column]
    /// The source's name fits beside its icon.
    let named: Bool
    let precise: Bool
    let order: LinkInvestigation.Order
    let gap: CGFloat = 10
    /// What they take together.
    var width: CGFloat { fields.reduce(-gap) { $0 + $1.width + gap } }

    /// Wide enough for the target before anything that only adds to it.
    private static let target: CGFloat = 128, room: CGFloat = 214

    @MainActor init(width: CGFloat, state: LinkInvestigation) {
        order = state.sort
        precise = state.filters.contains { $0.id.axis == .host }
        let source = !state.filters.contains { $0.id.axis == .source }
        // What failed or was refused moves nothing: its reason takes the place of the rates.
        let over = state.status == .failed || state.status == .rejected
        let space = gap
        var available = width - 28 + space
        var sizes: [Field: CGFloat] = [:]
        func assign(_ field: Field, _ size: CGFloat) {
            sizes[field] = size
            available -= size + space
        }
        func fit(_ field: Field, _ size: CGFloat, leaving room: CGFloat = 0) {
            if sizes[field] == nil, available >= size + space + room { assign(field, size) }
        }
        let time: CGFloat = precise ? 84 : 58
        assign(.state, 13)
        assign(.target, Self.target)
        if over { assign(.result, 118) } else {
            assign(.down, 72)
            assign(.up, 72)
        }
        if order == .bytes { assign(.traffic, 66) }
        if order == .latency { assign(.latency, 60) }
        fit(.exit, 98)
        fit(.time, time)
        if source { fit(.source, 19) }
        if !over { fit(.latency, 60) }
        // In the order they matter: none shows before those ahead of it.
        let spare = Self.room - Self.target
        var fits = true
        for (field, size) in [(Field.service, 44), (.rule, 82), (.traffic, 66), (.elapsed, 72)] as [(Field, CGFloat)] where sizes[field] == nil {
            fits = fits && available >= size + space + spare
            if fits { assign(field, size) }
        }
        named = fits && sizes[.source] != nil && available >= 96 + spare
        if named {
            sizes[.source] = 115
            available -= 96
        }
        if named || fits && !source { fit(.number, 46, leaving: spare) }
        for field in [Field.rule, .exit] where sizes[field] != nil && available > spare {
            let extra = min(90, ((available - spare) * 0.3).rounded())
            sizes[field, default: 0] += extra
            available -= extra
        }
        sizes[.target, default: 0] += available
        let ordered: [Field] = [.state, .source, .target, .service, .rule, .exit, .result, .down, .up, .traffic, .latency, .elapsed, .number, .time]
        fields = ordered.compactMap { field in sizes[field].map { Column(id: field, width: $0) } }
    }

    func title(_ field: Field) -> String {
        switch field {
        case .state: L("状态")
        case .source: named ? L("来源") : ""
        case .target: L("目标")
        case .service: L("协议")
        case .rule: L("命中规则")
        case .exit: L("出口")
        case .down: TextTable.text(.word, "side.download")
        case .up: TextTable.text(.word, "side.upload")
        case .traffic: L("累计")
        case .latency: L("首字节")
        case .elapsed: L("耗时")
        case .result: L("原因")
        case .number: L("编号")
        case .time: order == .ended ? L("结束") : L("开始")
        }
    }

    func stamp(_ value: UInt64) -> String {
        let time = TimelineRows.clock(value, seconds: true)
        return precise ? time + String(format: ".%03d", Int(value % 1000)) : time
    }
}

struct LinkColumnTitles: View {
    let columns: LinkColumns
    @Bindable var state: LinkInvestigation

    var body: some View {
        HStack(spacing: columns.gap) {
            ForEach(columns.fields) { item in
                heading(item.id).frame(width: item.width, alignment: item.id.alignment)
            }
        }
        .lineLimit(1).font(.system(size: 11.5, weight: .medium))
        .foregroundStyle(.secondary)
        .frame(height: 27)
        .frame(maxWidth: .infinity)
        .background(.bar)
        .overlay(alignment: .bottom) { Divider() }
    }

    private func sort(for field: LinkColumns.Field) -> LinkInvestigation.Order? {
        switch field {
        case .time: .recent
        case .latency: .latency
        case .traffic: .bytes
        case .down: .downRate
        case .up: .upRate
        default: nil
        }
    }

    @ViewBuilder private func heading(_ field: LinkColumns.Field) -> some View {
        if field == .state {
            Menu {
                Picker(L("排序"), selection: $state.sort) {
                    ForEach(LinkInvestigation.Order.allCases, id: \.self) { order in
                        Text(order.label).tag(order)
                    }
                }.pickerStyle(.inline).labelsHidden()
            } label: {
                Image(systemName: "arrow.up.arrow.down").font(.system(size: 10, weight: .medium))
                    .frame(width: 20, height: 24).contentShape(Rectangle())
            }.menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
                .help(L("排序 · ") + state.sort.label).accessibilityLabel(L("排序 · ") + state.sort.label)
        } else if let order = sort(for: field) {
            let selected = state.sort == order || field == .time && state.sort == .ended
            Button {
                state.sort = field == .time && state.sort == .recent ? .ended : order
            } label: {
                HStack(spacing: 3) {
                    if field == .down { Text("↓").foregroundStyle(Theme.downText) }
                    if field == .up { Text("↑").foregroundStyle(Theme.upText) }
                    Text(columns.title(field))
                    if selected { Image(systemName: "chevron.down").font(.system(size: 8, weight: .bold)) }
                }.foregroundStyle(selected ? Theme.t1 : Theme.t3).frame(height: 24).contentShape(Rectangle())
            }.buttonStyle(.plain).help(field == .time ? L("按最近开始或最近结束排序") : L("按%@排序", order.label))
                .accessibilityAddTraits(selected ? .isSelected : [])
        } else {
            Text(columns.title(field))
        }
    }
}
