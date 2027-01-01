import Foundation
import RivuletControl

/// Average rates over one interval, bytes per second.
public struct RatePoint: Equatable, Sendable {
    /// Start of the interval, Unix milliseconds.
    public var t: UInt64
    public var down: Double
    public var up: Double

    public init(t: UInt64, down: Double, up: Double) {
        self.t = t
        self.down = down
        self.up = up
    }
}

/// One bar per second for a minute, per minute for an hour, per hour for today.
public enum TrafficRange: String, CaseIterable, Sendable {
    case minute, hour, day

    public var label: String {
        switch self {
        case .minute: L("1 分钟")
        case .hour: L("1 小时")
        case .day: L("今天")
        }
    }

    /// Bars the chart has room for.
    public var slots: Int {
        switch self {
        case .minute: 60
        case .hour: 60
        case .day: 24
        }
    }

    public var stepMs: UInt64 {
        switch self {
        case .minute: 1000
        case .hour: 60_000
        case .day: 3_600_000
        }
    }
}

/// Turns the kernel's traffic samples (byte counts per interval) into rates, the same way
/// the panel does (`panel/src/lib/api/traffic.ts`).
public enum Traffic {
    public static let minuteMs: UInt64 = 60_000
    public static let quarterMs: UInt64 = 15 * 60_000

    /// The rates of a sample. A running interval (`partial`) is divided by the time it has
    /// run so far, so the newest bar does not dip just because the interval is not over.
    public static func rate(_ p: TrafficPoint, now: UInt64) -> RatePoint {
        let ms: UInt64
        if p.partial == true {
            let ran = now > p.timeMs ? now - p.timeMs : 0
            ms = max(1000, min(p.intervalMs, ran))
        } else {
            ms = p.intervalMs
        }
        let per = ms > 0 ? 1000 / Double(ms) : 0
        return RatePoint(t: p.timeMs, down: Double(p.downloadedBytes) * per, up: Double(p.uploadedBytes) * per)
    }

    /// Adds one second to coarser points (minutes, quarter hours): into the running interval,
    /// or as a new running interval. Points older than `keep` are dropped. Seconds older than
    /// the running interval are ignored. A running interval read from the kernel carries the
    /// time it had run then; from here on it spans `step`, so its rate is its bytes over the
    /// time it has run now (`rate`), not over the time it had run when it was read.
    public static func accumulate(_ points: [TrafficPoint], _ second: TrafficPoint, step: UInt64, keep: UInt64)
        -> [TrafficPoint]
    {
        // The kernel's Ring.record assigns the entire sample by its last millisecond,
        // even when the sampling clock is slightly offset from the wall-clock minute.
        let lastMs = second.timeMs + (max(1, second.intervalMs) - 1)
        let start = lastMs / step * step
        var next = points
        if let last = next.last, last.timeMs == start {
            var merged = last
            merged.partial = true
            merged.intervalMs = step
            merged.downloadedBytes += second.downloadedBytes
            merged.uploadedBytes += second.uploadedBytes
            merged.outbounds = adding(merged.outbounds, second.outbounds)
            if let extra = second.split {
                let prior = merged.split
                merged.split = TrafficSplit(
                    direct: (prior?.direct ?? 0) + extra.direct, mesh: (prior?.mesh ?? 0) + extra.mesh, proxy: (prior?.proxy ?? 0) + extra.proxy)
            }
            let (down, up) = peakRates(second)
            merged.peakDownloadRate = max(merged.peakDownloadRate ?? 0, down)
            merged.peakUploadRate = max(merged.peakUploadRate ?? 0, up)
            next[next.count - 1] = merged
        } else if next.last.map({ $0.timeMs < start }) ?? true {
            for i in next.indices where next[i].partial == true {
                next[i].partial = false
                next[i].intervalMs = step
            }
            let (down, up) = peakRates(second)
            next.append(
                TrafficPoint(
                    downloadedBytes: second.downloadedBytes, intervalMs: step, outbounds: second.outbounds, partial: true,
                    peakDownloadRate: down, peakUploadRate: up, split: second.split, timeMs: start, uploadedBytes: second.uploadedBytes))
        } else {
            return points
        }
        let cutoff = start > keep ? start - keep : 0
        if let firstKept = next.firstIndex(where: { $0.timeMs >= cutoff }), firstKept > 0 {
            next.removeFirst(firstKept)
        }
        return next
    }

    /// A point's fastest second, bytes per second. A second without the kernel's figure is
    /// its own speed; a coarser point without it (saved before the kernel counted it) is
    /// at least its average.
    static func peakRates(_ p: TrafficPoint) -> (down: UInt64, up: UInt64) {
        let per = 1000 / Double(max(1, p.intervalMs))
        return (p.peakDownloadRate ?? UInt64(Double(p.downloadedBytes) * per),
                p.peakUploadRate ?? UInt64(Double(p.uploadedBytes) * per))
    }

    /// The fastest second among `points`, bytes per second.
    public static func peak(_ points: some Sequence<TrafficPoint>) -> (down: Double, up: Double) {
        points.reduce((0.0, 0.0)) { best, p in
            let (down, up) = peakRates(p)
            return (max(best.0, Double(down)), max(best.1, Double(up)))
        }
    }

    /// The kernel can retain sixty finished minutes plus the one in progress.
    /// Use the same window as the chart, including empty slots after a long pause.
    public static func hourPeak(_ points: [TrafficPoint], now: Date) -> (down: Double, up: Double) {
        let current = UInt64(now.timeIntervalSince1970 * 1000) / minuteMs
        return peak(points.lazy.filter { minuteIndex($0.timeMs, current: current, range: .hour) != nil })
    }

    private static func minuteIndex(_ timeMs: UInt64, current: UInt64, range: TrafficRange) -> Int? {
        let index = timeMs / range.stepMs
        guard index <= current, current - index < UInt64(range.slots) else { return nil }
        return range.slots - 1 - Int(current - index)
    }

    /// Appends a second, keeping the last `keep` seconds.
    public static func appendSecond(_ points: [TrafficPoint], _ second: TrafficPoint, keep: Int = 60) -> [TrafficPoint] {
        var next = points
        if let last = next.last, last.timeMs >= second.timeMs { return points }
        next.append(second)
        if next.count > keep { next.removeFirst(next.count - keep) }
        return next
    }

    public static func localMidnight(_ now: Date, calendar: Calendar = .current) -> UInt64 {
        UInt64(calendar.startOfDay(for: now).timeIntervalSince1970 * 1000)
    }

    /// Bytes since local midnight, from quarter-hour points (the running one included).
    public static func todayTotals(_ quarters: [TrafficPoint], now: Date, calendar: Calendar = .current)
        -> (down: UInt64, up: UInt64)
    {
        let midnight = localMidnight(now, calendar: calendar)
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        var down: UInt64 = 0
        var up: UInt64 = 0
        for p in quarters where p.timeMs >= midnight && p.timeMs <= nowMs {
            down += p.downloadedBytes
            up += p.uploadedBytes
        }
        return (down, up)
    }

    /// Keep the classification the flow had at transfer time. Old points and
    /// unclassified bytes cannot be assigned from a currently loaded profile.
    static func destinations(_ quarters: [TrafficPoint], now: Date, calendar: Calendar = .current) -> HomeData.Destinations {
        let start = localMidnight(now, calendar: calendar)
        var result = HomeData.Destinations()
        for point in quarters where point.timeMs >= start {
            let total = point.uploadedBytes + point.downloadedBytes
            if let split = point.split, split.direct + split.mesh + split.proxy <= total {
                result.direct += split.direct
                result.mesh += split.mesh
                result.proxy += split.proxy
                result.unknown += total - split.direct - split.mesh - split.proxy
            } else {
                result.unknown += total
            }
        }
        return result
    }

    /// Bytes per outbound since local midnight, from quarter-hour points (the running one
    /// included).
    public static func todayOutbounds(_ quarters: [TrafficPoint], now: Date, calendar: Calendar = .current) -> [String: TrafficBytes] {
        let midnight = localMidnight(now, calendar: calendar)
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        return quarters.filter { $0.timeMs >= midnight && $0.timeMs <= nowMs }.reduce(into: [:]) { $0 = adding($0, $1.outbounds) ?? [:] }
    }

    /// Two per-outbound counts added up; nil when neither has any.
    static func adding(_ a: [String: TrafficBytes]?, _ b: [String: TrafficBytes]?) -> [String: TrafficBytes]? {
        guard let b else { return a }
        var sum = a ?? [:]
        for (name, bytes) in b {
            let was = sum[name] ?? TrafficBytes(downloadedBytes: 0, uploadedBytes: 0)
            sum[name] = TrafficBytes(downloadedBytes: was.downloadedBytes + bytes.downloadedBytes, uploadedBytes: was.uploadedBytes + bytes.uploadedBytes)
        }
        return sum
    }

    /// Hourly rates for today, local time, from quarter-hour points. Every hour boundary in
    /// every time zone falls on a quarter hour, so each point belongs to exactly one hour.
    /// The current hour is divided by the time it has run.
    public static func hourlyToday(_ quarters: [TrafficPoint], now: Date, calendar: Calendar = .current) -> [RatePoint] {
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        let midnight = calendar.startOfDay(for: now)
        var out: [RatePoint] = []
        for h in 0..<24 {
            guard let startDate = calendar.date(byAdding: .hour, value: h, to: midnight),
                let endDate = calendar.date(byAdding: .hour, value: h + 1, to: midnight)
            else { break }
            let start = UInt64(startDate.timeIntervalSince1970 * 1000)
            let end = UInt64(endDate.timeIntervalSince1970 * 1000)
            if start > nowMs { break }
            var down: UInt64 = 0
            var up: UInt64 = 0
            var seen = false
            for p in quarters where p.timeMs >= start && p.timeMs < end {
                down += p.downloadedBytes
                up += p.uploadedBytes
                seen = true
            }
            if !seen { continue }
            let secs = max(1, Double(min(end, nowMs) - start) / 1000)
            out.append(RatePoint(t: start, down: Double(down) / secs, up: Double(up) / secs))
        }
        return out
    }

    /// Places points into `range.slots` fixed slots ending at the current one, so bars keep
    /// their position as time moves; empty slots are nil.
    public static func slots(_ points: [RatePoint], range: TrafficRange, now: Date, calendar: Calendar = .current)
        -> [RatePoint?]
    {
        var out = [RatePoint?](repeating: nil, count: range.slots)
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        if range == .day {
            // Slot i is local hour i of today.
            let midnight = calendar.startOfDay(for: now)
            for p in points {
                let hour = calendar.component(.hour, from: Date(timeIntervalSince1970: Double(p.t) / 1000))
                if p.t >= UInt64(midnight.timeIntervalSince1970 * 1000), hour < out.count { out[hour] = p }
            }
            return out
        }
        let step = range.stepMs
        if range == .minute, let newest = points.max(by: { $0.t < $1.t }) {
            // The kernel stamps a second when it samples, not on the second, so a stamp's
            // second can skip one or repeat one. Seconds are counted back from the newest
            // instead, which stands in the last slot until a second goes by without one.
            let late = nowMs > newest.t + 2 * step ? Int((nowMs - newest.t - step) / step) : 0
            for p in points {
                let back = late + Int((Double(newest.t - p.t) / Double(step)).rounded())
                if back < range.slots { out[range.slots - 1 - back] = p }
            }
            return out
        }
        let current = nowMs / step
        for p in points {
            if let index = minuteIndex(p.t, current: current, range: range) { out[index] = p }
        }
        return out
    }
}
