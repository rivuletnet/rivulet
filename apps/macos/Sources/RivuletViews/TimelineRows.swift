import RivuletKit
import Foundation

/// The time of day as the insight pages write it.
public enum TimelineRows {
    // A single table can format dozens of timestamps per scroll. Configure
    // each formatter once and follow the system time zone across changes.
    private static let clocks: [DateFormatter] = ["HH:mm", "HH:mm:ss", L("d日 HH:mm"), L("d日 HH:mm:ss")].map { format in
        let formatter = DateFormatter()
        formatter.locale = RivuletLanguage.current.locale
        formatter.timeZone = .autoupdatingCurrent
        formatter.dateFormat = format
        return formatter
    }

    package static func clock(_ ms: UInt64, day: Bool = false, seconds: Bool = false, millis: Bool = false) -> String {
        let formatter = clocks[(day ? 2 : 0) + (seconds ? 1 : 0)]
        return formatter.string(from: Date(timeIntervalSince1970: Double(ms) / 1000)) + (millis ? String(format: ".%03d", Int(ms % 1000)) : "")
    }

    package static func range(_ interval: Range<UInt64>) -> String {
        clock(interval.lowerBound, seconds: true) + " – " + clock(interval.upperBound, seconds: true)
    }
}

/// Distinct historical keys may have the same display label.
public enum SiteNames {
    public static func clashing(_ names: [(key: String, shown: String)]) -> Set<String> {
        let by = Dictionary(grouping: names, by: \.shown)
        return Set(by.filter { Set($0.value.map(\.key)).count > 1 }.keys)
    }
}
