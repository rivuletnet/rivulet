using System.Globalization;
using Rivulet.Control;

namespace Rivulet;

/// <summary>One row of the log: a day's heading, or an event and the entries in a row that said it.</summary>
public sealed record LogRow
{
    public required string Key { get; init; }
    /// <summary>The heading's words; null for an event.</summary>
    public string? Day { get; init; }
    public IReadOnlyList<LogEntry> Entries { get; init; } = [];
    public LogEvent? Event { get; init; }
    /// <summary>Its details show under it.</summary>
    public bool Open { get; init; }

    public LogEntry? Last => Entries.Count > 0 ? Entries[^1] : null;
    public LogLevel Level => Last?.Level ?? LogLevel.Unknown;

    // A run grows by its last entry; a row that did not grow is the same row.
    public bool Equals(LogRow? other) => other is not null && Key == other.Key && Day == other.Day && Open == other.Open && Entries.Count == other.Entries.Count && Last?.Seq == other.Last?.Seq && Event?.Text == other.Event?.Text;
    public override int GetHashCode() => Key.GetHashCode();
}

public static class LogLines
{
    public static readonly IReadOnlyList<LogLevel> Levels = [LogLevel.Error, LogLevel.Warn, LogLevel.Info, LogLevel.Debug, LogLevel.Trace];

    public static string Label(LogLevel level) => level switch
    {
        LogLevel.Error => "错误", LogLevel.Warn => "警告", LogLevel.Info => "信息", LogLevel.Debug => "调试", LogLevel.Trace => "跟踪", _ => level.Name(),
    };

    /// <summary>Whether a level is at least as severe as another.</summary>
    public static bool Reaches(LogLevel level, LogLevel least) => level != LogLevel.Unknown && level <= least;

    /// <summary>
    /// The lines, oldest first, with a heading where a day begins. As events, a run of the same
    /// level and sentence is one row that keeps the key of its first entry.
    /// </summary>
    public static List<LogRow> Rows(IEnumerable<(LogEntry Entry, LogEvent Event)> lines, ulong now, bool raw)
    {
        var o = new List<LogRow>();
        DateOnly? day = null;
        List<LogEntry>? run = null;
        foreach (var (entry, said) in lines)
        {
            var date = DateOnly.FromDateTime(Format.Local(entry.TimeMs));
            if (date != day)
            {
                o.Add(new() { Key = $"day {date:o}", Day = Title(date, now) });
                day = date;
                run = null;
            }
            if (!raw && run is not null && o[^1] is { Event: { } last } row && row.Level == entry.Level && last.Kind == said.Kind && last.Text == said.Text)
            {
                run.Add(entry);
                o[^1] = row with { Entries = run };
                continue;
            }
            run = [entry];
            o.Add(new() { Key = $"{entry.Seq}", Entries = run, Event = said });
        }
        return o;
    }

    /// <summary>`今天`, `12月10日 星期三`.</summary>
    private static string Title(DateOnly day, ulong now)
    {
        var today = DateOnly.FromDateTime(Format.Local(now));
        if (day == today) return "今天";
        return (day.Year == today.Year ? "" : $"{day.Year}年") + $"{day.Month}月{day.Day}日 " + new[] { "星期日", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六" }[(int)day.DayOfWeek];
    }

    /// <summary>A line as a reader pastes it: `2026-12-11 15:30:02 WARN …`.</summary>
    public static string Raw(LogEntry e) => $"{Format.Local(e.TimeMs).ToString("yyyy-MM-dd HH:mm:ss", CultureInfo.InvariantCulture)} {e.Level.Name().ToUpperInvariant()} {e.Message}";

    public static string Raw(IEnumerable<LogEntry> entries) => string.Join("\n", entries.Select(Raw));
}

/// <summary>The log at a glance: the rows in order, and how many errors and warnings they hold.</summary>
public sealed class LogIndex(IReadOnlyList<LogRow> rows)
{
    private readonly List<LogRow> _lines = [.. rows.Where(r => r.Day is null)];

    public int Count(LogLevel level) => _lines.Where(r => r.Level == level).Sum(r => r.Entries.Count);
    public int Total => _lines.Sum(r => r.Entries.Count);

    /// <summary>The next older row of the level, starting over at the newest.</summary>
    public LogRow? Previous(LogLevel level, string? before)
    {
        int at = before is null ? -1 : _lines.FindIndex(r => r.Key == before);
        return (at > 0 ? _lines.FindLastIndex(at - 1, at, r => r.Level == level) : -1) is >= 0 and var i ? _lines[i] : _lines.FindLast(r => r.Level == level);
    }

    /// <summary>At most so many of the rows, evenly spread; of the rows one stands for, the selected or the worst.</summary>
    public IReadOnlyList<LogRow> Marks(int limit, string? selected)
    {
        if (limit <= 0) return [];
        if (_lines.Count <= limit) return _lines;
        return [.. Enumerable.Range(0, limit).Select(i =>
        {
            var part = _lines[(i * _lines.Count / limit)..((i + 1) * _lines.Count / limit)];
            return part.Find(r => r.Key == selected) ?? part.FindLast(r => r.Level == LogLevel.Error) ?? part.FindLast(r => r.Level == LogLevel.Warn) ?? part[0];
        })];
    }
}
