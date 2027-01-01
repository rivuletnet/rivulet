using Rivulet.Control;

namespace Rivulet;

/// <summary>How far back 发现 looks.</summary>
public enum DiscoverySpan { Day, Days }

/// <summary>
/// The traffic over time, the problems in it and what moved the most. The problems are read
/// while the insight is open, the rest only while 发现 shows.
/// </summary>
public sealed class DiscoveryModel(KernelStore store)
{
    private const ulong Day = 24 * 60 * Traffic.MinuteMs;
    /// <summary>How long an answer stands: a day's bars move slowly, a problem can start any moment.</summary>
    public const ulong EveryMs = 60_000, ProblemsEveryMs = 15_000;
    private const int MostKept = 5000;

    private DiscoverySpan _span;
    private string? _network;
    private string _search = "";
    /// <summary>Set only for a problem further back than the span.</summary>
    private ulong? _until;
    /// <summary>What the span was before a problem moved it.</summary>
    private DiscoverySpan? _resting;
    private IReadOnlyList<InsightProblem> _problems = [];
    private (string? Network, DiscoverySpan Span, ulong? Until) Question => (_network, _span, _until);
    private ((string?, DiscoverySpan, ulong?) Question, ulong AtMs)? _answered;
    private ulong? _problemsAt;
    private int _asked, _inspected;
    private bool _showing;

    public event Action? Changed;

    public static ulong Length(DiscoverySpan span) => span == DiscoverySpan.Day ? Day : 10 * Day;
    public static string Title(DiscoverySpan span) => span == DiscoverySpan.Day ? L.Get("FullDay") : L.Get("TenDays");
    /// <summary>Bars asked for: quarter hours, or three hours at a time.</summary>
    private static uint Bars(DiscoverySpan span) => span == DiscoverySpan.Day ? 96u : 80u;

    public InsightOverview? Overview { get; private set; }
    public IReadOnlyList<InsightOrigin> Apps { get; private set; } = [];
    public IReadOnlyList<InsightSiteUsage> Sites { get; private set; } = [];
    /// <summary>The kernel was asked and has no record to give.</summary>
    public bool Unavailable { get; private set; }
    /// <summary>The problems were read once.</summary>
    public bool Loaded { get; private set; }
    public ulong? Selection { get; private set; }
    public InsightProblemDetail? Detail { get; private set; }
    /// <summary>How many connections of the chosen problem are still kept one by one.</summary>
    public ulong Kept { get; private set; }

    public string Search
    {
        get => _search;
        set
        {
            if (value == _search) return;
            _search = value;
            Changed?.Invoke();
        }
    }

    /// <summary>Every network when null.</summary>
    public string? Network
    {
        get => _network;
        set
        {
            if (value == _network) return;
            Select(null);
            (_network, _problems, Loaded, _problemsAt) = (value, [], false, null);
            (Troubles, Conditions) = (Troubles.None, Troubles.None.Conditions);
            Changed?.Invoke();
            _ = Refresh();
        }
    }

    public DiscoverySpan Span => _span;

    /// <summary>The user's own choice stays when the problem goes.</summary>
    public void Choose(DiscoverySpan span)
    {
        _resting = null;
        if (span == _span) return;
        (_span, _until) = (span, null);
        Changed?.Invoke();
        _ = Refresh();
    }

    /// <summary>Whether 发现 itself is on screen.</summary>
    public bool Showing
    {
        get => _showing;
        set
        {
            _showing = value;
            if (value) _ = Refresh();
        }
    }

    // Problems

    /// <summary>Those the user is told of. One too brief or too uncertain for that only marks its site, and leads here from there.</summary>
    public IReadOnlyList<InsightProblem> Listed => [.. _problems.Where(p => p.Level != ConclusionLevel.RecordOnly || p.Id == Selection)];
    /// <summary>Those the search leaves.</summary>
    public IReadOnlyList<InsightProblem> Found => Search.Trim() is { Length: > 0 } q ? [.. Listed.Where(p => Matches(p, q))] : Listed;

    private bool Matches(InsightProblem p, string query)
    {
        var words = Say(p);
        return new[] { words.Title, words.Headline, words.Object, p.Object.Name, p.Site?.Key }.Concat((p.Sites ?? []).SelectMany(s => new[] { s.Site.Name, s.Site.Key }))
            .Any(t => t?.Contains(query, StringComparison.OrdinalIgnoreCase) == true);
    }

    public ProblemWords Say(InsightProblem p) => new(p, store.NetworkName, store.Summary.Label);

    /// <summary>Those going on that the user can feel.</summary>
    public int Pressing => _problems.Count(p => p.IsRunning && p.Level != ConclusionLevel.RecordOnly && p.Tone != ProblemTone.Note);
    public InsightProblem? Running(ulong? id) => _problems.FirstOrDefault(p => p.Id == id && p.IsRunning);
    /// <summary>What a node is going through.</summary>
    public InsightProblem? Trouble(string node) => _problems.FirstOrDefault(p => p.IsRunning && p.Object.Kind == ConclusionObjectKind.Node && p.Object.Name == node);
    /// <summary>The problem a connection was in.</summary>
    public InsightProblem? Covering(FlowRow row) => Listed.FirstOrDefault(p => p.Tone != ProblemTone.Note && p.Covers(row));

    /// <summary>The nodes that do well while this one does not, and what each takes.</summary>
    public IReadOnlyDictionary<string, double> Measured(string besides) => _problems.Where(p => p.IsRunning && p.Object.Kind == ConclusionObjectKind.Node && p.Object.Name == besides)
        .SelectMany(p => p.Measures ?? []).Where(m => m is { Leg: InsightLeg.Node, Outbound: not null, NowMs: not null } && m.Slow != true)
        .GroupBy(m => m.Outbound!).ToDictionary(g => g.Key, g => g.Min(m => m.NowMs!.Value));

    /// <summary>The problem that shows: the chosen one once all of it was read, and until then what showed before.</summary>
    public InsightProblem? Selected => Detail?.Problem.Id == _shown ? Detail?.Problem : _problems.FirstOrDefault(p => p.Id == _shown);
    private ulong? _shown;

    /// <summary>What the listed problems do to connections and what they are of.</summary>
    public Troubles Troubles { get; private set; } = Troubles.None;

    /// <summary>How a site or a node is doing, by what is only recorded too: to choose another node.</summary>
    public IReadOnlyDictionary<LinkKey, InsightCondition> Conditions { get; private set; } = new Dictionary<LinkKey, InsightCondition>();

    public void Select(ulong? id)
    {
        if (id == Selection) return;
        Selection = id;
        if (id is null) (_shown, Detail, Kept) = (null, null, 0);
        _inspected++;
        if (_problems.FirstOrDefault(p => p.Id == id) is not { } problem) (_span, _resting, _until) = (_resting ?? _span, null, null);
        else
        {
            ulong now = Clock.Now;
            _resting ??= _span;
            // A problem that began before the bars do needs the longer view, and one before that a view that ends some days after it.
            if (problem.StartedMs + Length(_span) < now || _until is not null)
            {
                _span = problem.StartedMs + Length(DiscoverySpan.Day) < now ? DiscoverySpan.Days : DiscoverySpan.Day;
                _until = problem.StartedMs + Length(DiscoverySpan.Days) < now ? Math.Min(now, problem.LastMs + 4 * Day) : null;
            }
            _ = Inspect();
        }
        Changed?.Invoke();
        _ = Refresh();
    }

    // Reading

    private void Again()
    {
        (_answered, _problemsAt) = (null, null);
        _ = Refresh();
    }

    public void Open()
    {
        store.Reopened += Again;
        Again();
    }

    public void Close()
    {
        store.Reopened -= Again;
        _showing = false;
    }

    /// <summary>Reads what is due.</summary>
    public Task Refresh() => Task.WhenAll(LoadProblems(), LoadPage());

    private async Task LoadPage()
    {
        ulong now = Clock.Now;
        var question = Question;
        if (!_showing || !store.Status.IsOpen || _answered is { } last && last.Question == question && now < last.AtMs + EveryMs) return;
        _answered = (question, now);
        ulong since = (question.Until ?? now) - Length(question.Span);
        var overview = store.Try(Methods.InsightOverview, new InsightOverviewQuery { Bars = Bars(question.Span), NetworkId = question.Network, SinceMs = since, UntilMs = question.Until });
        var apps = store.Try(Methods.InsightOrigins, new InsightOriginsQuery { Limit = 100, NetworkId = question.Network, SinceMs = since, UntilMs = question.Until });
        var sites = store.Try(Methods.InsightSites, new InsightSitesQuery { Limit = 100, NetworkId = question.Network, SinceMs = since, UntilMs = question.Until });
        await Task.WhenAll(overview, apps, sites);
        if (question != Question) return;
        Unavailable = overview.Result is null;
        if (Unavailable) _answered = null;
        else (Overview, Apps, Sites) = (overview.Result, apps.Result?.Origins ?? [], sites.Result?.Sites ?? []);
        Changed?.Invoke();
    }

    private async Task LoadProblems()
    {
        ulong now = Clock.Now;
        if (!store.Status.IsOpen || now < _problemsAt + ProblemsEveryMs) return;
        _problemsAt = now;
        int asked = ++_asked;
        var answer = await store.Try(Methods.InsightProblems, new InsightProblemsQuery { NetworkId = _network });
        if (asked != _asked) return;
        if (answer is null)
        {
            _problemsAt = null;
            return;
        }
        (_problems, Loaded) = (answer.Problems, true);
        (Troubles, Conditions) = (new(_problems.Where(p => p.Level != ConclusionLevel.RecordOnly)), new Troubles(_problems).Conditions);
        if (Selection is { } id)
        {
            if (_problems.All(p => p.Id != id)) Select(null);
            else await Inspect();
        }
        Changed?.Invoke();
    }

    private async Task Inspect()
    {
        if (Selection is not { } id) return;
        int inspected = ++_inspected;
        var detail = await store.Try(Methods.InsightProblem, new InsightProblemQuery { Id = id });
        // The kernel's own count is of every way out at the time.
        var list = detail?.Flows is null ? null : await store.Try(Methods.FlowsList, Page(detail.Problem, 1));
        if (inspected != _inspected || detail is null && _shown == id) return;
        (_shown, Detail, Kept) = (id, detail, list?.Total ?? 0);
        Changed?.Invoke();
    }

    // Its connections

    /// <summary>The connections of a problem that are still kept one by one.</summary>
    public async Task<FlowEvidence?> Connections(InsightProblem problem)
    {
        return await store.ReadFlows(Page(problem, MostKept)) is { Flows: { Count: > 0 } flows } list ? new(Say(problem).Title, [.. flows.Select(FlowRow.Of)], (ulong)flows.Count < list.Total) : null;
    }

    private static FlowPage Page(InsightProblem p, uint limit) => new()
    {
        Limit = limit, Scope = FlowScope.Closed, SinceMs = p.StartedMs, UntilMs = (p.EndedMs ?? Clock.Now) + 1,
        Filter = new()
        {
            NetworkId = p.NetworkId, Outbound = p.Object.Kind == ConclusionObjectKind.Node ? p.Object.Name : null, Service = p.Object.Kind == ConclusionObjectKind.Site ? p.Site?.Key ?? p.Object.Name : null,
        },
    };

    /// <summary>
    /// Who an app of a problem is. The kernel calls each of them an app there, the system's
    /// processes too, while everywhere else those are what they are.
    /// </summary>
    public FlowOrigin Origin(InsightAppBytes app)
    {
        var known = Apps.FirstOrDefault(o => o.Key == app.Key && o.Kind is FlowOriginKind.App or FlowOriginKind.System);
        return new() { Key = app.Key, Kind = known?.Kind ?? app.Kind, Name = known?.Name ?? app.Name };
    }
}
