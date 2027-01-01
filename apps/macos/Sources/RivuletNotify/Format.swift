import Foundation

/// Number formatting shared by every client: rates and totals in bytes with decimal
/// prefixes, as macOS counts them (1 MB = 1,000,000 bytes): `KB/s`, `MB/s`, `GB/s` and
/// `KB`, `MB`, `GB`; latency in milliseconds with one decimal below 10; three
/// significant digits. Views set them in tabular figures.
public enum Format {
    static let byteUnits = [L("B"), L("KB"), L("MB"), L("GB"), L("TB"), L("PB")]
    package static let rateUnits = byteUnits.map { $0 + L("/s") }
    package static let msUnit = L("ms")

    /// `18.4 GB`, `512 B`.
    public static func bytes(_ value: Double) -> String {
        let (number, unit) = splitBytes(value)
        return "\(number) \(unit)"
    }

    /// Traffic of a provider's plan, `200 GB`: the panels it is compared with count in steps of
    /// 1024 and write GB all the same.
    public static func plan(_ bytes: UInt64) -> String {
        let (number, unit) = scaled(Double(bytes), units: byteUnits, step: 1024)
        return "\(number) \(unit)"
    }

    /// `4.21 MB/s`.
    public static func rate(_ bytesPerSecond: Double) -> String {
        let (number, unit) = splitRate(bytesPerSecond)
        return "\(number) \(unit)"
    }

    /// A total's number and unit apart, for layouts that set the unit smaller.
    public static func splitBytes(_ value: Double) -> (String, String) {
        scaled(value, units: byteUnits)
    }

    /// A rate's number and unit apart: `("4.21", "MB/s")`.
    public static func splitRate(_ bytesPerSecond: Double) -> (String, String) {
        scaled(bytesPerSecond, units: rateUnits)
    }

    static func scaled(_ value: Double, units: [String], step: Double = 1000) -> (String, String) {
        guard value.isFinite, value > 0 else { return ("0", units[0]) }
        var v = value
        var i = 0
        // What would round to a whole step is one of the next unit.
        while v >= step - 0.5 && i < units.count - 1 {
            v /= step
            i += 1
        }
        return (significant(v, whole: i == 0), units[i])
    }

    /// `8.4 ms`, `42 ms`, `<0.1 ms`: one decimal below 10, whole above.
    public static func ms(_ value: Double) -> String {
        guard value.isFinite, value >= 0 else { return "—" }
        return msFigure(value) + " " + msUnit
    }

    package static func msFigure(_ value: Double) -> String {
        guard value.isFinite, value >= 0 else { return "—" }
        if value < 0.05 { return L("<0.1") }
        if value < 9.95 { return String(format: "%.1f", locale: RivuletLanguage.current.locale, value) }
        return "\(Int(value.rounded()))"
    }

    /// Whole milliseconds as the kernel reports most of them: `42 ms`, `<1 ms` (they are
    /// rounded down, so 0 is a real result). No decimal is made up for them.
    public static func ms(_ value: UInt64) -> String {
        (value < 1 ? "<1" : "\(value)") + " " + msUnit
    }

    /// A duration the kernel reports twice: in microseconds when it can (`8.4 ms`, `42 ms`),
    /// else in whole milliseconds as they are (`8 ms`, `<1 ms`).
    public static func ms(us: UInt64?, ms: UInt64) -> String {
        msFigure(us: us, ms: ms) + " " + msUnit
    }

    /// The same without the unit, for a list that writes it once: `8.4`, `42`, `<1`.
    public static func msFigure(us: UInt64?, ms: UInt64) -> String {
        guard let us else { return ms < 1 ? "<1" : "\(ms)" }
        // A stage that did not happen (no TLS to shake hands for) took no time at all.
        if us == 0 { return "0" }
        return msFigure(Double(us) / 1000)
    }

    static func significant(_ v: Double, whole: Bool) -> String {
        if whole { return String(Int(v.rounded())) }
        // Binary plan units can still reach 1023. Keep the compact integer ungrouped.
        if v >= 99.95 { return String(format: "%.0f", v) }
        if v >= 9.995 { return String(format: "%.1f", locale: RivuletLanguage.current.locale, v) }
        return String(format: "%.2f", locale: RivuletLanguage.current.locale, v)
    }

    /// `8 分钟前`, `刚刚`.
    public static func ago(_ ms: UInt64, now: Date) -> String {
        let seconds = max(0, now.timeIntervalSince1970 - Double(ms) / 1000)
        if seconds < 45 { return L("刚刚") }
        if seconds < 3600 { return L("%@ 分钟前", Int((seconds / 60).rounded())) }
        if seconds < 86400 { return L("%@ 小时前", Int(seconds / 3600)) }
        return L("%@ 天前", Int(seconds / 86400))
    }

    /// `52 分钟后`, `2 小时后`.
    public static func until(_ ms: UInt64, now: Date) -> String {
        L("%@后", remaining(ms, now: now))
    }

    /// Space-limited countdowns, with the same rounding as the full phrase.
    public static func remaining(_ ms: UInt64, now: Date) -> String {
        let seconds = max(0, Double(ms) / 1000 - now.timeIntervalSince1970)
        if seconds < 60 { return L("不到 1 分钟") }
        if seconds < 3600 { return L("%@ 分钟", Int((seconds / 60).rounded(.up))) }
        return L("%@ 小时", Int(seconds / 3600))
    }

    /// The time between two checks: `6 小时`, `1 天`, `90 分钟`.
    public static func interval(_ ms: UInt64) -> String {
        let minutes = max(1, ms / 60_000)
        if minutes % 1440 == 0 { return L("%@ 天", minutes / 1440) }
        return minutes % 60 == 0 ? L("%@ 小时", minutes / 60) : L("%@ 分钟", minutes)
    }

    /// How long since `ms`: `12 秒`, `3 分钟`, `2 小时 5 分`.
    public static func elapsed(from ms: UInt64, now: Date) -> String {
        let s = Int(max(0, now.timeIntervalSince1970 - Double(ms) / 1000))
        if s < 60 { return L("%@ 秒", s) }
        if s < 3600 { return L("%@ 分钟", s / 60) }
        return L("%@ 小时 %@ 分", s / 3600, s % 3600 / 60)
    }

    /// `2026-11-28`.
    public static func date(_ ms: UInt64) -> String {
        let f = DateFormatter()
        f.locale = RivuletLanguage.current.locale
        f.dateFormat = L("yyyy-MM-dd")
        return f.string(from: Date(timeIntervalSince1970: Double(ms) / 1000))
    }

    public static func clock(_ ms: UInt64) -> String {
        let f = DateFormatter()
        f.locale = RivuletLanguage.current.locale
        f.dateFormat = "HH:mm:ss"
        return f.string(from: Date(timeIntervalSince1970: Double(ms) / 1000))
    }
}
