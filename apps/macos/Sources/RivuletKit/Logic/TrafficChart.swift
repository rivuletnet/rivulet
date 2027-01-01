import Foundation

/// The traffic chart every client draws the same way: dense bars a point apart, no
/// corners and no tracks behind them. Download stands above a thin zero line and takes
/// most of the height; upload hangs below it in a narrow band on its own scale, so the
/// chart shows what each direction is doing while the numbers compare their sizes. The
/// newest bar drawn is solid, the others a little lighter. Android (`logic/TrafficChart.kt`) and
/// the panel (`src/lib/traffic-chart.ts`) draw from the same figures; their tests check the
/// constants against these.
public enum TrafficChart {
    /// The download's share of the chart's height, above the zero line; upload has the rest.
    public static let downShare = 0.75
    /// The least height of a bar that moved anything at all, points.
    public static let minBar = 1.0
    /// Space between two bars, points.
    public static let gap = 1.0
    /// Space between the zero line and the bars on either side, points.
    public static let lineGap = 1.0
    /// The zero line's thickness, points, in `t4` at this opacity.
    public static let lineWidth = 0.5
    public static let lineOpacity = 0.5
    /// Every bar but the newest.
    public static let olderOpacity = 0.85
    /// Every bar but the one pointed at, while one is.
    public static let dimmedOpacity = 0.35
    /// The home page's chart on Apple platforms: older bars recede into the gradient behind them, and
    /// a day's few bars stand a little further apart.
    package static let overviewOlderOpacity = 0.62
    package static func overviewGap(_ slots: Int) -> Double { slots <= 24 ? 3 : 2 }
    /// Their labels under the chart's two ends.
    package static func overviewAxis(_ range: TrafficRange) -> (start: String, end: String) {
        range == .day ? ("00:00", "24:00") : (range.label + L("前"), L("现在"))
    }

    /// The kernel's seconds don't line up with the clock. Follow the last sample to its
    /// new slot, and skip the animation entirely when neither window has any bars.
    package static func advances(_ old: [RatePoint?], to next: [RatePoint?]) -> Bool {
        guard old.count == next.count, let last = old.lastIndex(where: { $0 != nil }),
              last > 0, old[last]?.t == next[last - 1]?.t else { return false }
        func moved(_ point: RatePoint?) -> Bool {
            guard let point else { return false }
            return point.down > 0 || point.up > 0
        }
        return old.contains(where: moved) || next.contains(where: moved)
    }

    /// A clipped chart's room ends at this many times the 90th percentile of the slots that
    /// moved anything, when a few slots stand far above the rest; the taller bars stop at the
    /// room's edge with a gap a little short of their end.
    public static let clipFactor = 3.0
    /// The clipped bar's piece past the gap, and the gap, points.
    public static let clipTip = 2.0
    public static let clipGap = 1.5

    /// One slot's bars; a direction that moved nothing has none.
    public struct Bar: Equatable, Sendable {
        public var slot: Int
        public var down: CGRect?
        public var up: CGRect?
        /// The piece past the gap of a clipped bar, at its far end.
        public var downTip: CGRect?
        public var upTip: CGRect?
    }

    public struct Layout: Equatable, Sendable {
        public var bars: [Bar]
        /// Where the zero line runs, from the top.
        public var zeroY: Double
        /// What fills each direction's room: the range's fastest slot.
        public var downTop: Double
        public var upTop: Double
    }

    /// The bars of `slots` in a `width` by `height` chart, edges on the device's pixels
    /// (`scale` per point).
    /// With `clip`, a direction whose few slots stand far above the rest fills its room at
    /// ``clippedTop(_:)`` instead, and the bars above it end in a gap and a tip.
    public static func layout(_ slots: [RatePoint?], width: Double, height: Double, scale: Double = 2, clip: Bool = false) -> Layout {
        func px(_ v: Double) -> Double { (v * scale).rounded() / scale }
        let n = max(slots.count, 1)
        let slot = width / Double(n)
        let zeroY = px(height * downShare)
        let downRoom = max(0, zeroY - lineGap)
        let upRoom = max(0, height - zeroY - lineGap)
        let downs = slots.map { $0?.down ?? 0 }, ups = slots.map { $0?.up ?? 0 }
        let downTop = clip ? clippedTop(downs) : top(downs)
        let upTop = clip ? clippedTop(ups) : top(ups)
        var bars: [Bar] = []
        for (i, p) in slots.enumerated() {
            guard let p else { continue }
            let x = px(Double(i) * slot)
            let w = max(1 / scale, px(Double(i + 1) * slot) - gap - x)
            let dh = barHeight(p.down, top: downTop, room: downRoom, scale: scale)
            let uh = barHeight(p.up, top: upTop, room: upRoom, scale: scale)
            if dh == 0 && uh == 0 { continue }
            var bar = Bar(
                slot: i,
                down: dh > 0 ? CGRect(x: x, y: zeroY - lineGap - dh, width: w, height: dh) : nil,
                up: uh > 0 ? CGRect(x: x, y: zeroY + lineGap, width: w, height: uh) : nil)
            let cut = clipTip + clipGap
            if p.down > downTop, let r = bar.down, r.height > cut + minBar {
                bar.downTip = CGRect(x: r.minX, y: r.minY, width: w, height: clipTip)
                bar.down = CGRect(x: r.minX, y: r.minY + cut, width: w, height: r.height - cut)
            }
            if p.up > upTop, let r = bar.up, r.height > cut + minBar {
                bar.upTip = CGRect(x: r.minX, y: r.maxY - clipTip, width: w, height: clipTip)
                bar.up = CGRect(x: r.minX, y: r.minY, width: w, height: r.height - cut)
            }
            bars.append(bar)
        }
        return Layout(bars: bars, zeroY: zeroY, downTop: downTop, upTop: upTop)
    }

    /// The largest value, which fills its direction's room; 1 when nothing moved.
    public static func top(_ values: [Double]) -> Double {
        let m = values.max() ?? 0
        return m > 0 ? m : 1
    }

    /// The room's top for a clipped chart: ``clipFactor`` times the 90th percentile of the
    /// values above zero, when the largest is beyond that; else the largest.
    public static func clippedTop(_ values: [Double]) -> Double {
        let moved = values.filter { $0 > 0 }.sorted()
        guard let largest = moved.last else { return 1 }
        let p90 = moved[Int(Double(moved.count - 1) * 0.9)]
        return min(largest, p90 * clipFactor)
    }

    /// A bar as tall as its share of the room, and at least `minBar` when anything moved.
    public static func barHeight(_ value: Double, top: Double, room: Double, scale: Double = 2) -> Double {
        guard value > 0, room > 0 else { return 0 }
        let h = (value / top * room * scale).rounded() / scale
        return min(room, max(minBar, h))
    }

    /// Under the chart's left edge; the right one is `现在`.
    public static func start(_ range: TrafficRange) -> String {
        switch range {
        case .minute: L("−60 秒")
        case .hour: L("−1 小时")
        case .day: "0:00"
        }
    }
}
