import Foundation
import RivuletControl

/// Where the problems stand on the chart of a day: the bars each one covers, and a place for
/// its name above them where it hides neither a bar nor another name.
package enum DayMarks {
    package struct Mark: Identifiable, Equatable {
        package let id: UInt64
        package let bars: ClosedRange<Int>
        package let running: Bool
        package let started: UInt64
    }

    package static func marks(_ problems: [InsightProblem], on bars: [InsightBar], until end: UInt64) -> [Mark] {
        problems.compactMap { problem in
            let last = problem.lastMs
            guard let first = bars.first, problem.startedMs < end, last >= first.startMs,
                  let from = bars.lastIndex(where: { $0.startMs <= max(problem.startedMs, first.startMs) }),
                  let to = bars.lastIndex(where: { $0.startMs <= max(last, first.startMs) }) else { return nil }
            return Mark(id: problem.id, bars: from...max(from, to), running: problem.endedMs == nil, started: problem.startedMs)
        }
    }

    /// The names that fit, by mark. What holds now comes first, then the latest; one without
    /// room is left out rather than squeezed in.
    package static func place(_ marks: [Mark], widths: [UInt64: CGFloat], tops: [CGFloat], step: CGFloat, width: CGFloat,
                              line: CGFloat = 16) -> [UInt64: CGRect] {
        var out: [UInt64: CGRect] = [:]
        let order = marks.sorted { $0.running != $1.running ? $0.running : $0.started > $1.started }
        for mark in order {
            guard let size = widths[mark.id], size <= width else { continue }
            let center = step * (CGFloat(mark.bars.lowerBound) + CGFloat(mark.bars.upperBound) + 1) / 2
            let x = min(width - size, max(0, center - size / 2))
            let under = max(0, Int(x / step))...min(tops.count - 1, Int((x + size) / step))
            var frame = CGRect(x: x, y: (tops[under].min() ?? 0) - line - 3, width: size, height: line)
            // Over another name when there is room above it.
            for _ in out {
                guard let other = out.values.first(where: { $0.insetBy(dx: -8, dy: 0).intersects(frame) }) else { break }
                frame.origin.y = other.minY - line
            }
            if frame.minY >= 0 { out[mark.id] = frame }
        }
        return out
    }
}

/// The times under the chart, on whole hours or days of the local clock.
package struct DayTicks {
    package struct Tick: Equatable, Identifiable {
        package let at: UInt64
        package let label: String
        package var id: UInt64 { at }
    }

    /// Whether the days are named, by the bars that show: those of a span just chosen may still be
    /// on their way.
    package static func countsDays(_ range: Range<UInt64>) -> Bool { range.upperBound - range.lowerBound > 2 * DiscoveryReport.Span.day.length }

    package static func ticks(_ range: Range<UInt64>, days: Bool, every step: Int, calendar: Calendar = .current) -> [Tick] {
        var out: [Tick] = []
        let end = Date(timeIntervalSince1970: Double(range.upperBound) / 1000)
        var at = calendar.startOfDay(for: Date(timeIntervalSince1970: Double(range.lowerBound) / 1000))
        while at < end {
            let ms = UInt64(max(0, at.timeIntervalSince1970) * 1000)
            let parts = calendar.dateComponents([.month, .day, .hour], from: at)
            if range.contains(ms) {
                out.append(Tick(at: ms, label: days ? L("%@月%@日", parts.month ?? 0, parts.day ?? 0) : String(format: "%02d:00", parts.hour ?? 0)))
            }
            guard let next = calendar.date(byAdding: days ? .day : .hour, value: days ? step : 1, to: at) else { break }
            at = next
            // Whole steps of the clock, also over a day of 23 or 25 hours.
            while !days, at < end, calendar.component(.hour, from: at) % step != 0, let later = calendar.date(byAdding: .hour, value: 1, to: at) { at = later }
        }
        return out
    }
}
