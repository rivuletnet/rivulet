using Rivulet.Control;

namespace Rivulet;

/// <summary>The last 24 hours of an app, a site or an outbound.</summary>
public abstract record SubjectAnswer
{
    public sealed record App(InsightOrigin Origin, IReadOnlyList<InsightAppPoint> Hours) : SubjectAnswer;
    public sealed record Site(InsightSiteDetail Detail) : SubjectAnswer;
    public sealed record Exit(InsightOutboundUse Use, InsightCurve? Curve, IReadOnlyList<InsightSiteUsage> Sites) : SubjectAnswer;
}

/// <summary>
/// What 连接 has narrowed itself to, and the ways to make it go better. Read when it is
/// chosen, once a minute after and as soon as something can send connections another way, never
/// for one that is not on screen.
/// </summary>
public sealed class SubjectModel(KernelStore store)
{
    /// <summary>A choice made here, to go back from.</summary>
    public sealed record Change(string Group, string From, string To);

    private readonly Dictionary<string, Change> _changes = [];
    private (LinkKey Key, string? Network)? _asked;
    private ulong _at;
    /// <summary><see cref="KernelStore.Turns"/> when it was asked.</summary>
    private int _turns;
    private int _read;

    public event Action? Changed;

    public SubjectAnswer? Answer { get; private set; }
    /// <summary>It was asked for and the kernel knows nothing of it.</summary>
    public bool Empty { get; private set; }

    public void Close() => Show(null, null);

    /// <summary>Reads another one, or nothing; the same one again once a minute and once something can send it another way.</summary>
    public async void Show(LinkKey? key, string? network)
    {
        (LinkKey, string?)? question = key is null ? null : (key, network);
        bool same = question == _asked;
        ulong now = Clock.Now;
        int turns = store.Turns;
        if (same && (question is null || now < _at + DiscoveryModel.EveryMs && turns == _turns)) return;
        (_asked, _at, _turns) = (question, now, turns);
        int read = ++_read;
        if (!same)
        {
            (Answer, Empty) = (null, false);
            Test.Forget();
            Changed?.Invoke();
        }
        if (key is null) return;
        var answer = await Load(key, network);
        if (read != _read) return;
        (Answer, Empty) = (answer ?? Answer, answer is null && Answer is null);
        Changed?.Invoke();
    }

    private async Task<SubjectAnswer?> Load(LinkKey key, string? network)
    {
        switch (key.Axis)
        {
            case FlowAxis.Source:
                var origins = store.Try(Methods.InsightOrigins, new InsightOriginsQuery { Kind = key.Kind, Limit = 200, NetworkId = network, Sites = true });
                var hours = key.Kind == FlowOriginKind.App ? store.Try(Methods.InsightApps, new InsightAppsQuery { App = key.Name, Network = network }) : Task.FromResult<InsightApps?>(null);
                await Task.WhenAll(origins, hours);
                return origins.Result?.Origins.FirstOrDefault(o => o.Key == key.Name) is { } origin ? new SubjectAnswer.App(origin, hours.Result?.Series ?? []) : null;
            case FlowAxis.Site:
                return await store.Try(Methods.InsightSite, new InsightSiteQuery { NetworkId = network, Site = key.Name }) is { } site ? new SubjectAnswer.Site(site) : null;
            default:
                var usage = store.Try(Methods.InsightOutboundUsage, new InsightOutboundUsageQuery { NetworkId = network, Outbound = key.Name });
                var through = store.Try(Methods.InsightSites, new InsightSitesQuery { Limit = 30, NetworkId = network, Outbound = key.Name });
                await Task.WhenAll(usage, through);
                return usage.Result?.Outbounds.FirstOrDefault(o => o.Outbound == key.Name) is { } use ? new SubjectAnswer.Exit(use, usage.Result.Curve, through.Result?.Sites ?? []) : null;
        }
    }

    /// <summary>The test of the site, and its result since the site was chosen.</summary>
    public SiteTesting Test { get; } = new(store);

    /// <summary>Goes to the host of the site that the kernel says to test.</summary>
    public Task Try(InsightSiteDetail detail) => Test.Run(detail.Usage.Site.Key, detail.TestTarget.Length > 0 ? detail.TestTarget : detail.Usage.Site.Key);

    // Changing the way

    public bool IsDirect(string outbound) => store.Summary.Find(outbound)?.Role == Role.Direct;

    /// <summary>The node a member stands for in the end, through the groups in between.</summary>
    private string Node(string member) => store.Runtime?.Leaf(member) ?? member;

    /// <summary>What was changed here, and still is as it was changed to: the ways back.</summary>
    public IReadOnlyList<Change> Standing => [.. _changes.Values.Where(c => store.Selected(c.Group) == c.To).OrderBy(c => c.Group, StringComparer.Ordinal)];

    /// <summary>The groups whose own choice now is `outbound`, and that someone can change.</summary>
    public IReadOnlyList<string> Groups(string outbound) => [.. store.Groups.Where(g => store.IsManual(g) && store.Selected(g) == outbound).Order(StringComparer.Ordinal)];

    public async Task Switch(string group, string from, string to)
    {
        var made = new Change(group, from, to);
        if (_changes.GetValueOrDefault(group) == new Change(group, to, from)) _changes.Remove(group);
        else _changes[group] = made;
        await store.Select(group, to);
        Changed?.Invoke();
    }

    /// <summary>
    /// The outbound to go through instead: known to be clearly quicker, or to work where this
    /// one fails, and one that carries UDP when the site needs it. Null without enough to say so.
    /// Never what goes direct: a site that should is a rule's business.
    /// </summary>
    public InsightSiteOutbound? Better(InsightSiteDetail site, bool needsUdp)
    {
        if (site.Usage.Condition == InsightCondition.Fine || site.Outbounds.FirstOrDefault(o => o.Current == true) is not { } current) return null;
        var best = site.Outbounds.Where(o => o.Current != true && !IsDirect(o.Outbound) && o.Condition == InsightCondition.Fine && o.Response is { Enough: true, NowMs: not null } && !(needsUdp && o.Udp == false))
            .MinBy(o => o.Response.NowMs);
        if (best is null || site.Usage.Condition == InsightCondition.Failing) return best;
        return current.Response.NowMs is { } now && best.Response.NowMs is { } time && time < now * 0.8 && now - time > 30 ? best : null;
    }

    /// <summary>The members of a group that could stand in for a node: never what goes direct, which is quick and not what the group is for, nor a group that leads to the same node.</summary>
    private IEnumerable<string> Others(string outbound, string group) => store.Members(group).Where(m => Node(m) is var node && node != outbound && !IsDirect(node));

    /// <summary>
    /// The same for a node in trouble `since` then: another member of `group` that is doing
    /// well, by what was `measured` along with it, else by a test made since.
    /// </summary>
    public string? Better(string outbound, string group, IReadOnlyDictionary<LinkKey, InsightCondition> conditions, IReadOnlyDictionary<string, double> measured, ulong since)
    {
        if (!conditions.TryGetValue(LinkKey.Exit(outbound), out var condition)) return null;
        var members = Others(outbound, group).Where(m => !conditions.ContainsKey(LinkKey.Exit(Node(m)))).ToList();
        if (members.Where(measured.ContainsKey).MinBy(m => measured[m]) is { } known) return known;
        ulong? Time(string tag) => store.Latency(tag) is { Error: null } r && r.TestedAtMs >= since ? r.UnifiedMs ?? r.ColdMs : null;
        var best = members.Where(m => Time(m) is not null).MinBy(Time);
        return best is null || condition == InsightCondition.Slow && Time(outbound) is { } now && Time(best) >= now ? null : best;
    }

    /// <summary>What to test to find a better way than this node: it and what could stand in for it.</summary>
    public IReadOnlyList<string> Candidates(string outbound) => [outbound, .. Groups(outbound).SelectMany(g => Others(outbound, g)).Distinct().Order(StringComparer.Ordinal)];
}
