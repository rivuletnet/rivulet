import RivuletControl
import RivuletKit
import SwiftUI

extension Theme {
    package static func leg(_ leg: InsightLeg) -> Color {
        switch leg {
        case .router, .broadband, .dns: legLocal
        case .node: legNode
        case .site: legSite
        default: t4
        }
    }
}

/// `437 ms`, the unit quieter than the number.
package struct Milliseconds: View {
    let value: Double?
    let size: CGFloat
    let style: Font.TextStyle
    let weight: Font.Weight

    package init(value: Double?, size: CGFloat = 13, style: Font.TextStyle = .subheadline, weight: Font.Weight = .medium) {
        self.value = value
        self.size = size
        self.style = style
        self.weight = weight
    }

    package var body: some View {
        let parts = value.map { Format.ms($0).split(separator: " ", maxSplits: 1).map(String.init) } ?? ["—"]
        HStack(alignment: .firstTextBaseline, spacing: 3) {
            Text(parts[0]).font(.overview(size, style, weight: value == nil ? .regular : weight)).monospacedDigit()
                .foregroundStyle(value == nil ? Theme.t4 : Theme.t1)
            if parts.count > 1 { Text(parts[1]).font(.overview(max(10.5, size * 0.72), .caption2)).foregroundStyle(Theme.t3) }
        }.lineLimit(1).fixedSize()
    }
}

/// How long something takes on a scale it shares with its neighbours, and a mark where it
/// usually ends.
package struct MeasureMeter: View {
    let time: InsightMeasure
    let scale: Double
    let slow: Bool

    package init(time: InsightMeasure, scale: Double, slow: Bool = false) {
        self.time = time
        self.scale = scale
        self.slow = slow
    }

    package static func scale(_ times: [InsightMeasure]) -> Double {
        max(1, times.flatMap { [$0.nowMs ?? 0, $0.usualMs ?? 0] }.max() ?? 1) * 1.12
    }

    package var body: some View {
        Canvas { context, size in
            let bar = { (width: CGFloat) in Path(roundedRect: CGRect(x: 0, y: size.height / 2 - 2.5, width: width, height: 5), cornerRadius: 2) }
            context.fill(bar(size.width), with: .color(Theme.fill))
            if let now = time.nowMs {
                context.fill(bar(max(4, size.width * min(1, now / scale))), with: .color(slow ? Theme.reject : Theme.legNode))
            }
            if let usual = time.usualMs {
                let x = size.width * min(1, usual / scale)
                context.fill(Path(roundedRect: CGRect(x: x - 1, y: size.height / 2 - 6, width: 2, height: 12), cornerRadius: 1), with: .color(Theme.t1))
            }
        }
        .frame(height: 13)
        .help(time.usualMs.map { "平时 " + Format.ms($0) } ?? "")
        .accessibilityHidden(true)
    }
}

/// The parts of the way to a site, now above what they usually take.
package struct WayTimes: View {
    let way: InsightSiteOutbound
    let slowIn: InsightLeg?
    @ScaledMetric(relativeTo: .footnote) private var unit = 1.0

    package init(way: InsightSiteOutbound, slowIn: InsightLeg?) {
        self.way = way
        self.slowIn = slowIn
    }

    package var body: some View {
        let parts = way.segments ?? []
        let now = parts.reduce(0) { $0 + ($1.nowMs ?? 0) }, usual = parts.reduce(0) { $0 + ($1.usualMs ?? 0) }
        let scale = max(1, now, usual)
        VStack(alignment: .leading, spacing: 7) {
            row("现在", parts, \.nowMs, scale: scale, total: way.response.nowMs, now: true)
            if usual > 0 { row("平时", parts, \.usualMs, scale: scale, total: way.response.usualMs, now: false) }
            FlowLayout(spacing: 12, lineSpacing: 4) {
                ForEach(parts, id: \.leg) { part in
                    HStack(spacing: 5) {
                        Circle().fill(color(part.leg)).frame(width: 6, height: 6)
                        Text(part.leg.title).foregroundStyle(Theme.t3)
                        Text(part.nowMs.map { Format.ms($0).replacingOccurrences(of: " ms", with: "") } ?? "—").foregroundStyle(Theme.t2)
                    }
                }
            }.font(.overview(11.5, .caption)).monospacedDigit().lineLimit(1).minimumScaleFactor(0.85).padding(.top, 3)
        }
    }

    private func color(_ leg: InsightLeg) -> Color { leg == slowIn ? Theme.reject : Theme.leg(leg) }

    private func row(_ name: String, _ parts: [InsightSegment], _ value: KeyPath<InsightSegment, Double?>, scale: Double, total: Double?, now: Bool) -> some View {
        HStack(spacing: 10) {
            Text(name).font(.overview(12, .footnote)).foregroundStyle(Theme.t3).frame(width: 28 * unit, alignment: .leading)
            GeometryReader { area in
                HStack(spacing: 2) {
                    ForEach(parts, id: \.leg) { part in
                        if let time = part[keyPath: value], time > 0 {
                            RoundedRectangle(cornerRadius: 3).fill(now ? color(part.leg) : Theme.leg(part.leg).opacity(0.5))
                                .frame(width: max(3, (area.size.width - 6) * time / scale))
                                .help(part.leg.title + " " + Format.ms(time))
                        }
                    }
                }.frame(maxHeight: .infinity, alignment: .center)
            }.frame(height: now ? 18 : 8)
            Milliseconds(value: total, weight: now ? .semibold : .regular).frame(width: 60 * unit, alignment: .trailing)
        }
    }
}

/// The hosts that were not reached, where each of them got stuck and how often it was tried.
package struct TroubledHosts: View {
    let hosts: [HostReach.Trouble]
    /// The list has the site red.
    let marked: Bool
    @ScaledMetric(relativeTo: .footnote) private var unit = 1.0

    package init(hosts: [HostReach.Trouble], marked: Bool) {
        self.hosts = hosts
        self.marked = marked
    }

    package var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            PanelTitle(hosts.allSatisfy(\.broken) ? "传输中断的域名" : "没连上的域名").padding(.bottom, 4)
            ForEach(hosts.prefix(4)) { host in
                HStack(spacing: 10) {
                    Text(host.host).foregroundStyle(marked ? Theme.danger : Theme.t1).truncationMode(.middle).help(host.host)
                    Spacer(minLength: 0)
                    Text(host.stage).foregroundStyle(Theme.t3).fixedSize()
                    Text("\(host.attempts) 次").monospacedDigit().foregroundStyle(Theme.t3).fixedSize()
                        .frame(minWidth: 36 * unit, alignment: .trailing)
                }.font(.overview(12, .footnote)).lineLimit(1).frame(height: 24 * unit).accessibilityElement(children: .combine)
            }
            if hosts.count > 4 {
                Text("还有 \(hosts.count - 4) 个").font(.overview(12, .footnote)).monospacedDigit().foregroundStyle(Theme.t3).frame(height: 24 * unit)
            }
        }
    }
}

/// How many hosts of something in a list are in trouble, where no listed problem marks it.
package struct TroubledCount: View {
    let hosts: [HostReach.Trouble]

    package init(hosts: [HostReach.Trouble]) { self.hosts = hosts }

    package var body: some View {
        let words = HostReach.words(hosts) ?? ""
        HStack(spacing: 3) {
            Image(systemName: "xmark.circle").font(.overview(10, .caption2))
            Text(String(hosts.count)).monospacedDigit()
        }.foregroundStyle(Theme.t3).fixedSize().help(words).accessibilityElement(children: .ignore).accessibilityLabel(words)
    }
}

/// Times over a period, the usual range behind them. The stretch a problem ran in stands
/// out; the rest is quiet.
package struct MeasureCurve: View {
    let curve: InsightCurve
    /// The part of it to draw.
    let range: Range<UInt64>
    /// The problem's stretch.
    let stretch: Range<UInt64>?
    /// The range ends now.
    let live: Bool
    @State private var hover: CGFloat?

    package init(curve: InsightCurve, range: Range<UInt64>, stretch: Range<UInt64>? = nil, live: Bool = false) {
        self.curve = curve
        self.range = range
        self.stretch = stretch
        self.live = live
    }

    private struct Scale {
        let top: Double
        let ticks: [Double]
    }

    private var points: [InsightCurvePoint] { curve.points.filter { range.contains($0.startMs) } }

    /// Two steps of a round number that reach over everything drawn.
    private func scale(_ points: [InsightCurvePoint]) -> Scale {
        let most = max(1, points.compactMap(\.medianMs).max() ?? 0, curve.usualHighMs ?? 0)
        let unit = pow(10, floor(log10(most / 2)))
        let half = [1, 2, 2.5, 5, 10].map { $0 * unit }.first { $0 * 2 >= most } ?? most
        return Scale(top: half * 2, ticks: [0, half, half * 2])
    }

    package var body: some View {
        let points = points, scale = scale(points)
        VStack(spacing: 5) {
            HStack(alignment: .top, spacing: 8) {
                GeometryReader { area in
                    let size = area.size
                    Canvas { context, size in draw(points, scale, in: &context, size: size) }
                        .contentShape(Rectangle())
                        .readsUnderPointer { hover = $0?.x }
                        .overlay(alignment: .topLeading) { reading(points, scale, size: size) }
                }
                GeometryReader { area in
                    ForEach(scale.ticks, id: \.self) { tick in
                        Text(tick == 0 ? "0" : Format.ms(tick)).position(x: 24, y: area.size.height * (1 - tick / scale.top))
                    }
                }.frame(width: 48)
            }
            times
        }
        .font(.overview(11, .caption2)).monospacedDigit().foregroundStyle(Theme.t3).lineLimit(1)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(curve.leg.title)
        .accessibilityValue(points.last { $0.medianMs != nil }?.medianMs.map { Format.ms($0) } ?? "—")
    }

    private func x(_ time: UInt64, _ width: CGFloat) -> CGFloat {
        let length = Double(range.upperBound - range.lowerBound)
        return width * (Double(max(time, range.lowerBound) - range.lowerBound) / max(1, length)).clamped(0, 1)
    }

    private func draw(_ points: [InsightCurvePoint], _ scale: Scale, in context: inout GraphicsContext, size: CGSize) {
        func y(_ value: Double) -> CGFloat { size.height * (1 - value / scale.top) }
        for tick in scale.ticks {
            context.fill(Path(CGRect(x: 0, y: min(size.height - 0.5, y(tick)), width: size.width, height: 0.5)), with: .color(Theme.line))
        }
        if let low = curve.usualLowMs, let high = curve.usualHighMs {
            context.fill(Path(CGRect(x: 0, y: y(high), width: size.width, height: max(2, y(low) - y(high)))), with: .color(Theme.fill))
        }
        func at(_ point: InsightCurvePoint) -> CGPoint? {
            point.medianMs.map { CGPoint(x: x(point.startMs + point.durationMs / 2, size.width), y: y(min($0, scale.top))) }
        }
        let style = StrokeStyle(lineWidth: 1.75, lineCap: .round, lineJoin: .round)
        for (a, b) in zip(points, points.dropFirst()) {
            guard let from = at(a), let to = at(b) else { continue }
            var line = Path()
            line.move(to: from)
            line.addLine(to: to)
            context.stroke(line, with: .color([a, b].contains { stretch?.contains($0.startMs + $0.durationMs / 2) == true } ? Theme.reject : Theme.t3), style: style)
        }
        // A time with none beside it draws no line.
        for (i, point) in points.enumerated() {
            guard let p = at(point), i == 0 || points[i - 1].medianMs == nil, i == points.count - 1 || points[i + 1].medianMs == nil else { continue }
            context.fill(Path(ellipseIn: CGRect(x: p.x - 1.5, y: p.y - 1.5, width: 3, height: 3)), with: .color(Theme.t3))
        }
    }

    @ViewBuilder private func reading(_ points: [InsightCurvePoint], _ scale: Scale, size: CGSize) -> some View {
        if let hover, let point = points.filter({ $0.medianMs != nil }).min(by: {
            abs(x($0.startMs + $0.durationMs / 2, size.width) - hover) < abs(x($1.startMs + $1.durationMs / 2, size.width) - hover)
        }), let value = point.medianMs {
            let left = x(point.startMs + point.durationMs / 2, size.width), top = size.height * (1 - min(1, value / scale.top))
            Circle().fill(Theme.t1).frame(width: 6, height: 6).position(x: left, y: top)
            Text(TimelineRows.clock(point.startMs, seconds: false) + "  " + Format.ms(value))
                .font(.overview(11, .caption2, weight: .medium)).foregroundStyle(Theme.t1).fixedSize()
                .padding(.horizontal, 6).frame(height: 19)
                .background(Theme.raised, in: RoundedRectangle(cornerRadius: 5)).overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(Theme.line))
                .position(x: left.clamped(52, max(52, size.width - 52)), y: top > 30 ? top - 18 : top + 18)
        }
    }

    private var times: some View {
        GeometryReader { area in
            let width = area.size.width - 56
            let start = TimelineRows.clock(range.lowerBound, seconds: false)
            Text(start).position(x: 16, y: 7)
            Text(live ? "现在" : TimelineRows.clock(range.upperBound, seconds: false)).position(x: width - 16, y: 7)
            if let stretch, stretch.lowerBound > range.lowerBound {
                let at = x(stretch.lowerBound, width)
                if at > 54, at < width - 54 { Text(TimelineRows.clock(stretch.lowerBound, seconds: false)).position(x: at, y: 7) }
            }
        }.frame(height: 14)
    }
}

extension Comparable {
    package func clamped(_ low: Self, _ high: Self) -> Self { min(max(self, low), high) }
}

extension View {
    /// Where the pointer is over a chart, or the finger that rests on it; nil when it left.
    package func readsUnderPointer(_ read: @escaping (CGPoint?) -> Void) -> some View {
        #if os(macOS)
        onContinuousHover { phase in
            if case .active(let at) = phase { read(at) } else { read(nil) }
        }
        #else
        // A page scrolls under a finger that does not rest first.
        gesture(LongPressGesture(minimumDuration: 0.15).sequenced(before: DragGesture(minimumDistance: 0))
            .onChanged { if case .second(_, let drag?) = $0 { read(drag.location) } }
            .onEnded { _ in read(nil) })
        #endif
    }
}
