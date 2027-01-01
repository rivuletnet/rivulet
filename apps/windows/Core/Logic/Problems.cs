using Rivulet.Control;

namespace Rivulet;

/// <summary>What the marks of a problem are coloured by. A note is known, and nothing for the user to feel or do.</summary>
public enum ProblemTone { Failing, Slow, Note }

/// <summary>What is known of a problem besides its times.</summary>
public sealed record ProblemFact(string Label, string Value, bool Bad = false);

/// <summary>A problem in words: what the lists, the chart and its own page call it.</summary>
/// <param name="network">Names a network by its identifier.</param>
/// <param name="outbound">Names an outbound by its tag.</param>
public sealed class ProblemWords(InsightProblem problem, Func<string, string?> network, Func<string, string> outbound)
{
    private const string Subject = "{subject} ";

    public InsightProblem Problem => problem;

    private static string LocalNetwork => Words.Word("scope.local_network");

    /// <summary>What it happened to: `tokyo-naive`, `GitHub`, `家里`.</summary>
    public string Object => Name(problem.Object, problem.Site?.Name ?? problem.Site?.Key);

    /// <param name="site">What people call it, when it is a site.</param>
    private string Name(ConclusionObject of, string? site) => of.Kind switch
    {
        ConclusionObjectKind.Network => network(of.Name) ?? LocalNetwork,
        ConclusionObjectKind.Group => Nodes.GroupLabel(of.Name),
        ConclusionObjectKind.Node => outbound(of.Name),
        ConclusionObjectKind.Device => Words.Kind(ConclusionObjectKind.Device),
        _ => site ?? of.Name,
    };

    /// <summary>`tokyo-naive 变慢`, `GitHub 打不开`. Only the name for a kind newer than this app.</summary>
    public string Title => Phrase is { } p ? TextTable.Fill(p, new Dictionary<string, string> { ["subject"] = Object }) : Object;

    /// <summary>`变慢`, `打不开`: the title where the name already stands.</summary>
    public string? State => Phrase is { } p ? Bare(p) : null;

    /// <summary>The one the kernel names in `text`; by its kind for one of an earlier version.</summary>
    private string? Phrase => (problem.Text is { } t && t.StartsWith("problem.", StringComparison.Ordinal) ? TextTable.Problem.GetValueOrDefault(t["problem.".Length..]) : null)
        ?? PhraseOf(problem.Kind.Name(), problem.Object.Kind);

    private static string? PhraseOf(string kind, ConclusionObjectKind of) => TextTable.Problem.GetValueOrDefault($"{kind}/{of.Name()}") ?? TextTable.Problem.GetValueOrDefault(kind);
    private static string Bare(string phrase) => phrase.Replace(Subject, "", StringComparison.Ordinal);

    /// <summary>A condition as the problem that makes it so is called.</summary>
    public static string Said(InsightCondition condition, FlowAxis of) =>
        PhraseOf(condition.Name(), of == FlowAxis.Site ? ConclusionObjectKind.Site : ConclusionObjectKind.Node) is { } p ? Bare(p) : condition.Name();

    /// <summary>Where it lies, as far as the evidence tells: `慢在 tokyo-naive`. The title when it does not, or when this app has no words for it.</summary>
    public string Headline => problem.SlowIn is { } leg && TextTable.Leg.GetValueOrDefault(leg.Name() + "/slow") is { } p
        ? TextTable.Fill(p, new Dictionary<string, string> { ["outbound"] = Node, ["subject"] = Object }) : Title;

    /// <summary>The node the time went to, when only one can be meant.</summary>
    private string Node => problem.Object.Kind == ConclusionObjectKind.Node ? outbound(problem.Object.Name)
        : (problem.Measures ?? []).Where(m => m is { Slow: true, Leg: InsightLeg.Node, Outbound: not null }).ToList() is [var one] ? outbound(one.Outbound!) : Words.Node;

    public static string Leg(InsightLeg leg) => Words.Text(TextTable.Leg, leg.Name());

    // When

    /// <summary>`昨天 21:10`, or the time alone today.</summary>
    public string Start(ulong now) => (Format.Local(problem.StartedMs).Date == Format.Local(now).Date ? "" : Day(problem.StartedMs, now) + " ") + Format.HourMinute(problem.StartedMs);

    /// <summary>`01:27 起`, `21:10 · 42 分钟`. The day it is under says the rest.</summary>
    public string When(ulong now) => Lasted is { } lasted ? Format.HourMinute(problem.StartedMs) + lasted : Start(now) + L.Get("OngoingSuffix");

    /// <summary>The same with its day, for where no day stands above: `昨天 21:10 · 42 分钟`.</summary>
    public string Full(ulong now) => Start(now) + (Lasted ?? L.Get("OngoingSuffix"));

    private string? Lasted => problem.EndedMs is null ? null : " · " + Length(problem.LastMs - Math.Min(problem.LastMs, problem.StartedMs));

    public static string Length(ulong ms)
    {
        ulong minutes = ms / Traffic.MinuteMs, hours = minutes / 60;
        return minutes < 1 ? L.Get("LessThanMinute") : minutes < 60 ? L.F("Minutes", minutes)
            : hours < 24 ? minutes % 60 == 0 || hours >= 10 ? L.F("Hours", hours) : L.F("HoursMinutes", hours, minutes % 60)
            : hours % 24 == 0 ? L.F("Days", hours / 24) : L.F("DaysHours", hours / 24, hours % 24);
    }

    /// <summary>`今天`, `昨天`, `12月22日`.</summary>
    public static string Day(ulong ms, ulong now) => (Format.Local(now).Date - Format.Local(ms).Date).Days switch { 0 => L.Get("Today"), 1 => L.Get("Yesterday"), _ => Format.Day(ms) };

    // Facts

    /// <summary>What is known besides the times, and all there is without them.</summary>
    public IReadOnlyList<ProblemFact> Facts
    {
        get
        {
            bool measured = problem.Measures is { Count: > 0 };
            var facts = new List<ProblemFact>();
            void Add(string label, string? value, bool bad = false)
            {
                if (!string.IsNullOrEmpty(value)) facts.Add(new(label, value, bad));
            }
            foreach (var way in (problem.Outbounds ?? []).Where(o => o.Flows > 0)) Add(outbound(way.Outbound), L.F("FailuresOutOf", way.Failed, way.Flows), way.Failed * 2 > way.Flows);
            if (problem.Switch is { } change)
            {
                Add(L.Get("Previously"), outbound(change.From));
                Add(L.Get("SwitchedTo"), outbound(change.To));
                Add(L.Get("Reason"), change.Reason is { } reason ? TextTable.Reason.GetValueOrDefault(reason) : null);
                if (change.Failures is > 0 and var count) Add(L.Get("ConsecutiveFailures"), L.Count("Times", count));
            }
            if (!measured && problem.Object.Kind != ConclusionObjectKind.Network && problem.NetworkId is { } id) Add(Words.Kind(ConclusionObjectKind.Network), network(id));
            if (problem.NetworkChangedMs is { } changed) Add(L.Get("ConnectToNetwork"), Format.HourMinute(changed));
            if (!measured && problem.SitesAffected > 0) Add(L.Get("ImpactedSites"), L.F("ItemCount", problem.SitesAffected));
            if (problem.Action is { } action) Add(Words.Level(ConclusionLevel.Handled), TextTable.Action.GetValueOrDefault(action.Name()));
            if (!measured) Add(L.Get("End"), End);
            // What had the same cause and is not listed as a problem of its own, nor beside it as a site.
            var sites = (problem.Sites ?? []).Select(s => s.Site.Key).ToHashSet();
            Add(L.Get("SameCause"), string.Join(L.Get("ListSeparator"), (problem.Parts ?? []).Where(p => p.Object.Kind != ConclusionObjectKind.Site || !sites.Contains(p.Object.Name)).Select(p => Name(p.Object, p.SiteName)).Where(name => name != Object).Distinct()));
            return facts;
        }
    }

    /// <summary>Why it is over. Of one another took the place of, which one: without that there is nothing to tell.</summary>
    private string? End
    {
        get
        {
            if (problem is not { EndedMs: not null, End: { } end }) return null;
            if (end != ConclusionEnd.Superseded) return TextTable.ConclusionEnd.GetValueOrDefault(end.Name());
            if (problem.SupersededBy is not { } by) return null;
            string name = Name(by.Object, by.SiteName);
            string title = PhraseOf(by.Kind.Name(), by.Object.Kind) is { } p ? TextTable.Fill(p, new Dictionary<string, string> { ["subject"] = name }) : name;
            return Words.Text(TextTable.ConclusionEnd, "superseded/by", new Dictionary<string, string> { ["problem"] = title });
        }
    }
}

public static class Problems
{
    extension(InsightProblem p)
    {
        public bool IsRunning => p.EndedMs is null;

        public ProblemTone Tone => p.Kind switch
        {
            InsightProblemKind.Failing => ProblemTone.Failing,
            InsightProblemKind.Slow => ProblemTone.Slow,
            _ => p.Level is ConclusionLevel.NeedsYou or ConclusionLevel.TellsWhy ? ProblemTone.Slow : ProblemTone.Note,
        };

        /// <summary>Quiet for one that 发现 does not list.</summary>
        public ProblemTone Marked => p.Level == ConclusionLevel.RecordOnly ? ProblemTone.Note : p.Tone;

        /// <summary>The problem's object where the connections can be narrowed to it.</summary>
        public LinkKey? Point => p.Object.Kind switch
        {
            ConclusionObjectKind.Node => LinkKey.Exit(p.Object.Name), ConclusionObjectKind.Site => LinkKey.Site(p.Site?.Key ?? p.Object.Name), _ => null,
        };

        /// <summary>Whether a connection was open while it ran, through or to what it happened to.</summary>
        public bool Covers(FlowRow row) => row.Flow.StartedMs <= (p.EndedMs ?? ulong.MaxValue) && (row.Flow.EndedMs ?? ulong.MaxValue) >= p.StartedMs
            && (p.NetworkId is null || row.Flow.NetworkId is null || p.NetworkId == row.Flow.NetworkId)
            && (p.Point is { } point ? row.IsOf(point) : p.Object.Kind == ConclusionObjectKind.Network);

        /// <summary>The slow ones are never the ones left out.</summary>
        public IReadOnlyList<InsightProblemMeasure> Shown => p.Measures is { Count: > 4 } all ? [.. all.OrderBy(m => m.Slow == true ? 0 : 1).Take(4)] : p.Measures ?? [];
    }

    public static InsightMeasure Time(this InsightProblemMeasure m) =>
        new() { Enough = m.Enough, FromMs = m.FromMs, NowMs = m.NowMs, Samples = m.Samples, UsualHighMs = m.UsualHighMs, UsualLowMs = m.UsualLowMs, UsualMs = m.UsualMs };

    /// <summary>Those that hold now, then the others under the day they began, the latest first.</summary>
    public static IReadOnlyList<(string Title, IReadOnlyList<InsightProblem> Problems)> ByDay(IReadOnlyList<InsightProblem> problems, ulong now)
    {
        var running = problems.Where(p => p.IsRunning).ToList();
        var days = problems.Where(p => !p.IsRunning).OrderByDescending(p => p.StartedMs).GroupBy(p => ProblemWords.Day(p.StartedMs, now)).Select(g => (g.Key, (IReadOnlyList<InsightProblem>)[.. g]));
        return running.Count == 0 ? [.. days] : [(L.Get("Now"), running), .. days];
    }
}

/// <summary>Where the problems stand on the chart of a day: the bars each one covers, and a place for its name above them where it hides neither a bar nor another name.</summary>
public static class DayMarks
{
    public sealed record Mark(ulong Id, int From, int To, bool Running, ulong StartedMs);
    public readonly record struct Place(double X, double Y, double Width, double Height)
    {
        public bool Meets(Place other, double apart = 0) => X < other.X + other.Width + apart && other.X < X + Width + apart && Y < other.Y + other.Height && other.Y < Y + Height;
    }

    public static IReadOnlyList<Mark> Of(IEnumerable<InsightProblem> problems, IReadOnlyList<InsightBar> bars, ulong until)
    {
        var marks = new List<Mark>();
        if (bars.Count == 0) return marks;
        int At(ulong ms)
        {
            int i = bars.Count - 1;
            while (i > 0 && bars[i].StartMs > ms) i--;
            return i;
        }
        foreach (var p in problems)
            if (p.StartedMs < until && p.LastMs >= bars[0].StartMs) marks.Add(new(p.Id, At(p.StartedMs), Math.Max(At(p.StartedMs), At(p.LastMs)), p.IsRunning, p.StartedMs));
        return marks;
    }

    /// <summary>The names that fit, by mark. What holds now comes first, then the latest; one without room is left out rather than squeezed in.</summary>
    /// <param name="tops">Where each bar ends.</param>
    public static IReadOnlyDictionary<ulong, Place> Names(IEnumerable<Mark> marks, IReadOnlyDictionary<ulong, double> widths, IReadOnlyList<double> tops, double step, double width, double line = 16)
    {
        var placed = new Dictionary<ulong, Place>();
        foreach (var mark in marks.OrderByDescending(m => m.Running).ThenByDescending(m => m.StartedMs))
        {
            if (!widths.TryGetValue(mark.Id, out double size) || size > width) continue;
            double x = Math.Min(width - size, Math.Max(0, step * (mark.From + mark.To + 1) / 2 - size / 2));
            double top = double.MaxValue;
            for (int i = Math.Max(0, (int)(x / step)); i <= Math.Min(tops.Count - 1, (int)((x + size) / step)); i++) top = Math.Min(top, tops[i]);
            var place = new Place(x, top - line - 3, size, line);
            // Over another name when there is room above it.
            for (int i = 0; i < placed.Count; i++)
                foreach (var other in placed.Values)
                    if (place.Meets(other, 8)) place = place with { Y = other.Y - line };
            if (place.Y >= 0) placed[mark.Id] = place;
        }
        return placed;
    }

    /// <summary>The times under the chart, on whole hours or days of the local clock.</summary>
    public static IReadOnlyList<(ulong AtMs, string Label)> Ticks(ulong since, ulong until, bool days, int every)
    {
        var ticks = new List<(ulong, string)>();
        for (var at = Format.Local(since).Date; ; at = days ? at.AddDays(every) : at.AddHours(every))
        {
            ulong ms = Format.Unix(at);
            if (ms >= until) return ticks;
            if (ms >= since) ticks.Add((ms, days ? Format.Day(ms) : Format.HourMinute(ms)));
        }
    }
}
