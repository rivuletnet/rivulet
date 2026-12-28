using Rivulet.Control;

namespace Rivulet;

/// <summary>What the listed connections say of one app, site or outbound, whatever else the list is narrowed to.</summary>
public sealed record SubjectLive
{
    public int Total { get; private init; }
    public ulong Down { get; private init; }
    public ulong Up { get; private init; }
    /// <summary>
    /// Of the network that most of them use: one through another node for its UDP alone does
    /// not make a site go that way.
    /// </summary>
    public FlowRow? Latest { get; private init; }
    public bool UsesUdp { get; private init; }
    /// <summary>The hosts in trouble; null when all were reached.</summary>
    public Troubled? Troubled { get; private init; }
    public IReadOnlyList<HostTrouble> Hosts { get; private init; } = [];
    /// <summary>Nothing of it works, or not what a person opens.</summary>
    public bool Fails => Troubled?.Fails == true;
    /// <summary>The hosts the DNS server blocks.</summary>
    public int Blocked { get; private init; }
    /// <summary>The same of each site, for an app or an outbound.</summary>
    public IReadOnlyDictionary<string, Troubled> Sites { get; private init; } = new Dictionary<string, Troubled>();
    /// <summary>What marks it, as in the list.</summary>
    public Trouble? Trouble { get; private init; }
    private Func<string, InsightCondition> Doing { get; init; } = _ => InsightCondition.Fine;

    /// <summary>How a site of it is doing, as the list marks it.</summary>
    public InsightCondition Condition(SiteKey site) => Doing(site.Key);

    public static SubjectLive Of(IEnumerable<FlowRow> rows, LinkKey key, Func<string, bool> isDirect, Troubles? troubles = null)
    {
        var marks = troubles ?? Troubles.None;
        var own = rows.Where(r => r.IsOf(key)).ToList();
        var active = own.Where(r => r.Active).ToList();
        var went = own.Where(r => !r.TurnedAway).ToList();
        var reach = HostReach.Of(own, isDirect);
        var sites = key.Axis == FlowAxis.Site ? [] : own.GroupBy(r => r.Names.Site.Key).Select(g => (g.Key, Said: HostReach.Of(g, isDirect).Said(g.Key))).Where(s => s.Said is not null);
        var each = own.ToLookup(r => r.Names.Site.Key);
        return new()
        {
            Trouble = marks.Of(key, own), Doing = site => marks.Of(LinkKey.Site(site), each[LinkKey.Site(site)])?.Condition ?? InsightCondition.Fine,
            Total = own.Count, Troubled = reach.Said(key), Hosts = reach.InTrouble, Blocked = reach.Blocked,
            Down = active.Aggregate(0UL, (n, r) => n + r.Flow.DownloadRate), Up = active.Aggregate(0UL, (n, r) => n + r.Flow.UploadRate),
            UsesUdp = went.Any(r => r.Flow.Network == Network.Udp),
            Latest = went.GroupBy(r => r.Flow.Network).OrderByDescending(g => g.Count()).ThenBy(g => g.Key == Network.Tcp ? 0 : 1).FirstOrDefault()?.MaxBy(r => r.Flow.StartedMs),
            Sites = sites.ToDictionary(s => s.Key.Name, s => s.Said!),
        };
    }

    /// <summary>A site's report with what a test measured where its connections were too few to tell.</summary>
    public static InsightSiteDetail Tested(InsightSiteDetail site, InsightSiteOutbound? way)
    {
        if (way is null) return site;
        if (site.Outbounds.FirstOrDefault(o => o.Outbound == way.Outbound) is not { } known) return site with { Outbounds = [.. site.Outbounds, way] };
        if (known.Response.NowMs is not null) return site;
        var filled = known with { Response = known.Response with { NowMs = way.Response.NowMs }, Segments = way.Segments };
        return site with { Outbounds = [.. site.Outbounds.Select(o => ReferenceEquals(o, known) ? filled : o)] };
    }

    /// <summary>
    /// A site's report as the site goes now: the kernel said where it does when it was asked, and
    /// its connections since then tell at once that it goes another way. One from before tells
    /// nothing: the kernel is asked again as soon as something can send the site another way
    /// (<see cref="KernelStore.Turns"/>).
    /// </summary>
    public InsightSiteDetail Going(InsightSiteDetail site)
    {
        string? way = Latest is { Flow.Route.Outbound.Length: > 0 } row && row.Flow.StartedMs > site.AtMs ? row.Flow.Route.Outbound : null;
        if (way is null || site.Outbounds.FirstOrDefault(o => o.Current == true)?.Outbound == way) return site;
        var now = (site.Outbounds.FirstOrDefault(o => o.Outbound == way) ?? new()
        {
            Condition = InsightCondition.Fine, DownloadedBytes = 0, Failed = 0, Flows = 0, Outbound = way, Response = new() { Enough = false, Samples = 0 }, UploadedBytes = 0,
        }) with { Current = true };
        return site with
        {
            Outbounds = [now, .. site.Outbounds.Where(o => o.Outbound != way).Select(o => o with { Current = null })], SlowIn = null,
            Usage = site.Usage with { Outbound = way, Response = now.Response, Condition = now.Condition, Problem = null },
        };
    }

    /// <summary>What stands under a site's name: the way marked as in use, and the rule of its latest connection when that went the same way.</summary>
    public (string? Exit, string? Rule) Stands(InsightSiteDetail site)
    {
        string? exit = site.Outbounds.FirstOrDefault(o => o.Current == true)?.Outbound ?? site.Usage.Outbound ?? Latest?.Flow.Route.Outbound;
        return (exit, Latest is { } row && row.Flow.Route.Outbound == exit ? row.Rule : null);
    }
}
