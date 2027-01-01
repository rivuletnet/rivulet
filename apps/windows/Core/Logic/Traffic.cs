using Rivulet.Control;

namespace Rivulet;

/// <summary>Average rates over one interval starting at `T`, bytes per second.</summary>
public readonly record struct RatePoint(ulong T, double Down, double Up);

/// <summary>One bar per second for a minute, per minute for an hour, per hour for today.</summary>
public enum TrafficRange { Minute, Hour, Day }

/// <summary>Turns the kernel's samples (byte counts per interval) into rates, as every client does.</summary>
public static class Traffic
{
    public const ulong MinuteMs = 60_000;
    public const ulong QuarterMs = 15 * MinuteMs;

    public static string Label(this TrafficRange range) => range switch { TrafficRange.Minute => L.Get("OneMinute"), TrafficRange.Hour => L.Get("OneHour"), _ => L.Get("Today") };
    public static int Slots(this TrafficRange range) => range == TrafficRange.Day ? 24 : 60;
    public static ulong StepMs(this TrafficRange range) => range switch { TrafficRange.Minute => 1000, TrafficRange.Hour => MinuteMs, _ => 60 * MinuteMs };

    /// <summary>
    /// The rates of a sample. A running interval is divided by the time it has run so far,
    /// so the newest bar does not dip just because the interval is not over.
    /// </summary>
    public static RatePoint Rate(TrafficPoint p, ulong now)
    {
        ulong ms = p.Partial == true ? Math.Max(1000, Math.Min(p.IntervalMs, now > p.TimeMs ? now - p.TimeMs : 0)) : p.IntervalMs;
        double per = ms > 0 ? 1000.0 / ms : 0;
        return new(p.TimeMs, p.DownloadedBytes * per, p.UploadedBytes * per);
    }

    /// <summary>
    /// Adds one second to coarser points: into the running interval, or as a new one. Points
    /// older than `keep` are dropped, seconds older than the running interval ignored.
    /// </summary>
    public static List<TrafficPoint> Accumulate(IReadOnlyList<TrafficPoint> points, TrafficPoint second, ulong step, ulong keep)
    {
        // The kernel assigns the whole sample by its last millisecond.
        ulong start = (second.TimeMs + Math.Max(1, second.IntervalMs) - 1) / step * step;
        var next = points.ToList();
        var (down, up) = PeakRates(second);
        if (next.Count > 0 && next[^1].TimeMs == start)
        {
            var last = next[^1];
            next[^1] = last with
            {
                Partial = true,
                IntervalMs = step,
                DownloadedBytes = last.DownloadedBytes + second.DownloadedBytes,
                UploadedBytes = last.UploadedBytes + second.UploadedBytes,
                Outbounds = Adding(last.Outbounds, second.Outbounds),
                Split = second.Split is not { } s ? last.Split : new()
                {
                    Direct = (last.Split?.Direct ?? 0) + s.Direct, Mesh = (last.Split?.Mesh ?? 0) + s.Mesh, Proxy = (last.Split?.Proxy ?? 0) + s.Proxy,
                },
                PeakDownloadRate = Math.Max(last.PeakDownloadRate ?? 0, down),
                PeakUploadRate = Math.Max(last.PeakUploadRate ?? 0, up),
            };
        }
        else if (next.Count == 0 || next[^1].TimeMs < start)
        {
            for (int i = 0; i < next.Count; i++) if (next[i].Partial == true) next[i] = next[i] with { Partial = false, IntervalMs = step };
            next.Add(second with { TimeMs = start, IntervalMs = step, Partial = true, PeakDownloadRate = down, PeakUploadRate = up });
        }
        else return next;
        next.RemoveAll(p => p.TimeMs + keep < start);
        return next;
    }

    /// <summary>A point's fastest second; without the kernel's figure at least its average.</summary>
    private static (ulong Down, ulong Up) PeakRates(TrafficPoint p)
    {
        double per = 1000.0 / Math.Max(1, p.IntervalMs);
        return (p.PeakDownloadRate ?? (ulong)(p.DownloadedBytes * per), p.PeakUploadRate ?? (ulong)(p.UploadedBytes * per));
    }

    public static (double Down, double Up) Peak(IEnumerable<TrafficPoint> points) =>
        points.Select(PeakRates).Aggregate((0.0, 0.0), (best, p) => (Math.Max(best.Item1, p.Down), Math.Max(best.Item2, p.Up)));

    public static Dictionary<string, TrafficBytes>? Adding(IReadOnlyDictionary<string, TrafficBytes>? a, IReadOnlyDictionary<string, TrafficBytes>? b)
    {
        if (a is null && b is null) return null;
        var sum = new Dictionary<string, TrafficBytes>(a ?? new Dictionary<string, TrafficBytes>());
        foreach (var (name, x) in b ?? new Dictionary<string, TrafficBytes>())
            sum[name] = sum.GetValueOrDefault(name) is { } was
                ? new() { DownloadedBytes = was.DownloadedBytes + x.DownloadedBytes, UploadedBytes = was.UploadedBytes + x.UploadedBytes } : x;
        return sum;
    }

    public static ulong Midnight(ulong now) => Format.Unix(Format.Local(now).Date);

    private static IEnumerable<TrafficPoint> Today(IEnumerable<TrafficPoint> quarters, ulong now)
    {
        ulong midnight = Midnight(now);
        return quarters.Where(p => p.TimeMs >= midnight && p.TimeMs <= now);
    }

    /// <summary>Bytes since local midnight, from quarter-hour points.</summary>
    public static (ulong Down, ulong Up) TodayTotals(IEnumerable<TrafficPoint> quarters, ulong now) =>
        Today(quarters, now).Aggregate((0UL, 0UL), (sum, p) => (sum.Item1 + p.DownloadedBytes, sum.Item2 + p.UploadedBytes));

    /// <summary>Where today's bytes went, by the class each flow had when they moved.</summary>
    public static TrafficClasses TodayClasses(IEnumerable<TrafficPoint> quarters, ulong now)
    {
        var o = new TrafficClasses();
        foreach (var p in Today(quarters, now))
        {
            ulong total = p.DownloadedBytes + p.UploadedBytes;
            o = p.Split is { } s && s.Direct + s.Mesh + s.Proxy <= total
                ? new(o.Proxy + s.Proxy, o.Direct + s.Direct, o.Mesh + s.Mesh, o.Unknown + total - s.Direct - s.Mesh - s.Proxy)
                : o with { Unknown = o.Unknown + total };
        }
        return o;
    }

    public static IReadOnlyDictionary<string, TrafficBytes> TodayOutbounds(IEnumerable<TrafficPoint> quarters, ulong now) =>
        Today(quarters, now).Aggregate(new Dictionary<string, TrafficBytes>(), (sum, p) => Adding(sum, p.Outbounds)!);

    /// <summary>
    /// Hourly rates for today from quarter-hour points: every hour boundary in every time
    /// zone falls on one. The current hour is divided by the time it has run.
    /// </summary>
    public static List<RatePoint> HourlyToday(IReadOnlyList<TrafficPoint> quarters, ulong now)
    {
        var midnight = Format.Local(now).Date;
        var o = new List<RatePoint>();
        for (int h = 0; h < 24; h++)
        {
            ulong start = Format.Unix(midnight.AddHours(h));
            ulong end = Format.Unix(midnight.AddHours(h + 1));
            if (start > now) break;
            var points = quarters.Where(p => p.TimeMs >= start && p.TimeMs < end).ToList();
            if (points.Count == 0) continue;
            double seconds = Math.Max(1, (Math.Min(end, now) - start) / 1000.0);
            o.Add(new(start, points.Sum(p => (double)p.DownloadedBytes) / seconds, points.Sum(p => (double)p.UploadedBytes) / seconds));
        }
        return o;
    }

    /// <summary>
    /// Points in fixed slots ending at the current one, so bars keep their place as time
    /// moves; empty slots are null.
    /// </summary>
    public static RatePoint?[] Slots(IReadOnlyList<RatePoint> points, TrafficRange range, ulong now)
    {
        var o = new RatePoint?[range.Slots()];
        ulong step = range.StepMs();
        if (range == TrafficRange.Day)
        {
            ulong midnight = Midnight(now);
            foreach (var p in points) if (p.T >= midnight) o[Format.Local(p.T).Hour] = p;
            return o;
        }
        if (range == TrafficRange.Minute)
        {
            if (points.Count == 0) return o;
            // The kernel stamps a second when it samples, not on the second, so seconds are
            // counted back from the newest, which stands last until one goes by without any.
            ulong newest = points.Max(p => p.T);
            int late = now > newest + 2 * step ? (int)Math.Min((now - newest - step) / step, 1000) : 0;
            foreach (var p in points)
            {
                int back = late + (int)Math.Round((newest - p.T) / (double)step);
                if (back < o.Length) o[o.Length - 1 - back] = p;
            }
            return o;
        }
        ulong current = now / step;
        foreach (var p in points)
            if (p.T / step is var i && i <= current && current - i < (ulong)o.Length) o[o.Length - 1 - (int)(current - i)] = p;
        return o;
    }
}

/// <summary>Bytes by how they left: through nodes, direct, into a mesh network, or unclassified.</summary>
public readonly record struct TrafficClasses(ulong Proxy, ulong Direct, ulong Mesh, ulong Unknown)
{
    public ulong Total => Proxy + Direct + Mesh + Unknown;
}

/// <summary>
/// The traffic chart: download above a thin zero line with most of the height, upload below
/// it in a narrow band on its own scale.
/// </summary>
public static class TrafficChart
{
    public const double DownShare = 0.75;
    /// <summary>The least height of a bar that moved anything at all.</summary>
    public const double MinBar = 1;
    /// <summary>Space between the zero line and the bars on either side.</summary>
    public const double LineGap = 1;
    public const double OlderOpacity = 0.62;
    public const double DimmedOpacity = 0.35;

    /// <summary>One slot's bar: its left edge and width, and both heights (0 when nothing moved).</summary>
    public readonly record struct Bar(int Slot, double X, double Width, double Down, double Up);

    /// <summary>The bars of `slots`, edges on device pixels (`scale` per point).</summary>
    public static (List<Bar> Bars, double ZeroY) Layout(IReadOnlyList<RatePoint?> slots, double width, double height, double gap, double scale)
    {
        double Px(double v) => Math.Round(v * scale) / scale;
        double slot = width / Math.Max(slots.Count, 1), zero = Px(height * DownShare);
        double downTop = slots.Max(p => p?.Down ?? 0), upTop = slots.Max(p => p?.Up ?? 0);
        var bars = new List<Bar>();
        for (int i = 0; i < slots.Count; i++)
        {
            if (slots[i] is not { } p) continue;
            double x = Px(i * slot), w = Math.Max(1 / scale, Px((i + 1) * slot - gap) - x);
            double down = Height(p.Down, downTop, zero - LineGap, scale), up = Height(p.Up, upTop, height - zero - LineGap, scale);
            if (down > 0 || up > 0) bars.Add(new(i, x, w, down, up));
        }
        return (bars, zero);
    }

    private static double Height(double value, double top, double room, double scale) =>
        value <= 0 || room <= 0 ? 0 : Math.Min(room, Math.Max(MinBar, Math.Round(value / top * room * scale) / scale));
}
