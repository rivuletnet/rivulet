using System.Globalization;

namespace Rivulet;

/// <summary>
/// Number formatting shared with every client: decimal units (1 MB = 1,000,000 bytes), three
/// significant digits, milliseconds with one decimal below 10.
/// </summary>
public static class Format
{
    private static readonly string[] Russian = ["Б", "КБ", "МБ", "ГБ", "ТБ", "ПБ"];
    private static readonly string[] International = ["B", "KB", "MB", "GB", "TB", "PB"];
    private static string[] Units => L.Language == "ru" ? Russian : International;
    private static CultureInfo C => L.Current;

    /// <summary>`18.4 GB`, `512 B`.</summary>
    public static string Bytes(double value) => Join(SplitBytes(value));
    /// <summary>Traffic of a provider's plan, `200 GB`: the panels it is compared with count in steps of 1024 and write GB all the same.</summary>
    public static string Plan(double bytes) => Join(SplitBytes(bytes, 1024));
    /// <summary>`4.21 MB/s`.</summary>
    public static string Rate(double bytesPerSecond) => Join(SplitRate(bytesPerSecond));

    private static string Join((string Number, string Unit) p) => p.Number + " " + p.Unit;

    /// <summary>The number and unit apart, for layouts that set the unit smaller.</summary>
    public static (string Number, string Unit) SplitBytes(double value, int step = 1000)
    {
        if (!double.IsFinite(value) || value <= 0) return ("0", Units[0]);
        int i = 0;
        // What would round to a whole step is one of the next unit.
        for (; value >= step - 0.5 && i < Units.Length - 1; i++) value /= step;
        return (Significant(value, i == 0), Units[i]);
    }

    public static (string Number, string Unit) SplitRate(double bytesPerSecond)
    {
        var (number, unit) = SplitBytes(bytesPerSecond);
        return (number, unit + "/" + L.Get("Second"));
    }

    private static string Significant(double v, bool whole) =>
        whole || v >= 99.95 ? Round(v) : v.ToString(v >= 9.995 ? "0.0" : "0.00", C);

    private static string Round(double v) => Math.Round(v, MidpointRounding.AwayFromZero).ToString("0", C);

    /// <summary>`8.4 ms`, `42 ms`, `&lt;0.1 ms`.</summary>
    public static string Ms(double value) => !double.IsFinite(value) || value < 0 ? "—" : MsNumber(value) + " " + L.Get("Millisecond");

    public static string MsNumber(double value) => value < 0.05 ? "<" + 0.1.ToString("0.0", C) : value < 9.95 ? value.ToString("0.0", C) : Round(value);

    /// <summary>
    /// A duration the kernel reports twice, without its unit: in microseconds when it can
    /// (`8.4`, `42`), else in whole milliseconds as they are (`8`, `&lt;1`).
    /// </summary>
    public static string MsFigure(ulong? us, ulong ms) => us switch
    {
        null => ms < 1 ? "<1" : ms.ToString(C),
        // A stage that did not happen (no TLS to shake hands for) took no time at all.
        0 => "0",
        { } v => MsNumber(v / 1000.0),
    };

    public static string Percent(double share) => share >= 0.995 ? "100%" : share is > 0 and < 0.01 ? "<1%" : Round(share * 100) + "%";
    public static string Count(ulong n) => n.ToString("#,0", C);

    private static double Seconds(ulong from, ulong to) => to > from ? (to - from) / 1000.0 : 0;

    /// <summary>`8 分钟前`, `刚刚`.</summary>
    public static string Ago(ulong ms, ulong now) => Seconds(ms, now) switch
    {
        < 45 => L.Get("JustNow"),
        < 3600 and var s => L.F("MinutesAgo", Round(s / 60)),
        < 86400 and var s => L.F("HoursAgo", (int)(s / 3600)),
        var s => L.F("DaysAgo", (int)(s / 86400)),
    };

    /// <summary>`52 分钟`: how long is left.</summary>
    public static string Left(ulong ms, ulong now) => Seconds(now, ms) switch
    {
        < 60 => L.Get("UnderMinute"),
        <= 59 * 60 and var s => L.F("Minutes", Math.Ceiling(s / 60)),
        var s => L.F("Hours", Math.Max(1, (int)(s / 3600))),
    };

    /// <summary>`52 分钟后`, `2 小时后`.</summary>
    public static string Until(ulong ms, ulong now) => Seconds(now, ms) switch
    {
        < 60 => L.Get("InUnderMin"),
        <= 59 * 60 and var s => L.F("InMinutes", Math.Ceiling(s / 60)),
        var s => L.F("InHours", Math.Max(1, (int)(s / 3600))),
    };

    /// <summary>The time between two checks: `6 小时`, `1 天`, `90 分钟`.</summary>
    public static string Interval(ulong ms) => Math.Max(1, ms / 60_000) switch
    {
        var m when m % 1440 == 0 => L.F("Days", m / 1440),
        var m when m % 60 == 0 => L.F("Hours", m / 60),
        var m => L.F("Minutes", m),
    };

    /// <summary>How long since `ms`: `12 秒`, `3 分钟`, `2 小时 5 分`, `2 天 3 小时`.</summary>
    public static string Elapsed(ulong ms, ulong now) => (long)Seconds(ms, now) switch
    {
        < 60 and var s => L.F("Seconds", s),
        < 3600 and var s => L.F("Minutes", s / 60),
        < 86400 and var s => L.F("HoursMinutes", s / 3600, s % 3600 / 60),
        var s => L.F("DaysHours", s / 86400, s % 86400 / 3600),
    };

    /// <summary>`1 小时 2 分`, `3 分`, `40 秒`.</summary>
    public static string Duration(ulong ms) => (ms / 1000) switch
    {
        >= 3600 and var s => L.F("Hours", s / 3600) + (s % 3600 >= 60 ? L.F("MinuteSuffix", s % 3600 / 60) : ""),
        >= 60 and var s => L.F("ShortMinutes", s / 60),
        var s => L.F("Seconds", s),
    };

    public static DateTime Local(ulong ms) => TimeZoneInfo.ConvertTime(DateTimeOffset.FromUnixTimeMilliseconds((long)ms), Rivulet.Clock.Zone).DateTime;
    /// <summary>The moment a local time stands for.</summary>
    public static ulong Unix(DateTime local) => (ulong)new DateTimeOffset(local, Rivulet.Clock.Zone.GetUtcOffset(local)).ToUnixTimeMilliseconds();
    public static string Date(ulong ms) => Local(ms).ToString(L.Language == "zh" ? "yyyy-MM-dd" : "d", C);
    public static string Clock(ulong ms) => Local(ms).ToString("HH:mm:ss", C);
    public static string HourMinute(ulong ms) => Local(ms).ToString("HH:mm", C);
    /// <summary>`10:16` today, `12月14日 10:16` on another day.</summary>
    public static string Moment(ulong ms, ulong now) =>
        Local(ms).Date == Local(now).Date ? HourMinute(ms) : $"{Day(ms)} {HourMinute(ms)}";
    /// <summary>`12月14日`.</summary>
    public static string Day(ulong ms) => Local(ms).ToString(L.Get("DayPattern"), C);
}

/// <summary>
/// The wall clock, in Unix milliseconds as the kernel counts them. The sample kernel sets it
/// to the moment its answers were recorded, so the page looks as it did then.
/// </summary>
public static class Clock
{
    private static long _offset;

    public static TimeZoneInfo Zone { get; private set; } = TimeZoneInfo.Local;
    public static ulong Now => (ulong)(DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() + _offset);

    public static void Set(ulong now, TimeZoneInfo zone)
    {
        _offset = (long)now - DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
        Zone = zone;
    }
}
