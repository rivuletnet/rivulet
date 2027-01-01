using Rivulet.Control;

namespace Rivulet;

/// <summary>How interfaces treat an outbound type (`x-rivulet-role` in the configuration schema).</summary>
public enum Role { Node, Group, Direct, Block, Endpoint }

/// <summary>
/// What the home page reads from the kernel every few seconds while it shows. The kernel
/// infers and decides; what follows only arranges it.
/// </summary>
public sealed record HomeInput
{
    public DaemonInfo? Info { get; init; }
    public RuntimeState? Runtime { get; init; }
    public IReadOnlyDictionary<string, LatencyResult> Latency { get; init; } = new Dictionary<string, LatencyResult>();
    public IReadOnlyDictionary<string, Role> Roles { get; init; } = new Dictionary<string, Role>();
    public IReadOnlyList<Conclusion> Conclusions { get; init; } = [];
    /// <summary>A network's name by its identifier.</summary>
    public Func<string, string?> NetworkName { get; init; } = _ => null;
    public InsightOutbounds? Outbounds { get; init; }
    public InsightServices? Services { get; init; }
    public ulong Now { get; init; }

    /// <summary>What an outbound is. The kernel may run a group the configuration does not list, and the nodes of a subscription.</summary>
    public Role? RoleOf(string outbound) => Roles.TryGetValue(outbound, out var r) ? r
        : Runtime?.Groups.ContainsKey(outbound) == true ? Role.Group
        : Runtime?.Subscriptions?.Values.Any(nodes => nodes.Any(n => n.Name == outbound)) == true ? Role.Node : null;

    /// <summary>Active flows by how they leave: `按出口 代理 22 · 直连 9`. What the configuration no longer has was a node.</summary>
    public string ActiveCaption(IEnumerable<OutboundStats> outbounds)
    {
        (Role? Role, string Label)[] order = [(Role.Node, L.Get("Proxy")), (Role.Direct, Words.Direct), (Role.Endpoint, L.Get("Mesh")), (Role.Block, Words.Blocked)];
        var counts = outbounds.Where(o => o.ActiveFlows > 0)
            .GroupBy(o => RoleOf(o.Name) is { } r and not Role.Group ? r : Role.Node)
            .Select(g => (Role: g.Key, Count: g.Aggregate(0UL, (n, o) => n + o.ActiveFlows))).ToList();
        return counts.Count == 0 ? "" : (L.Language == "zh" ? L.Get("ByOutbound") : "") + Words.Join(from o in order from c in counts where c.Role == o.Role select $"{o.Label} {c.Count}");
    }
}

/// <summary>A median against its reference: what a bar with a tick draws.</summary>
public sealed record Measure(double Median, double? Reference = null, ulong? Samples = null)
{
    public static Measure? Of(InsightOutboundStage? s) => s is null ? null : new(s.MedianMs, s.Reference?.MedianMs, s.Samples);
    public static Measure Of(InsightStageSummary s) => new(s.MedianMs, s.Reference?.MedianMs, s.Samples);
}

/// <summary>Where a conclusion shows on the home page; the names are the shared fixture's.</summary>
public enum HomePlace { None, Card, Network, Node, Service, BelowCard }

/// <summary>Orange for what needs the user or tells why, grey for what the kernel handled.</summary>
public enum HomeTone { None, Orange, Gray }

/// <summary>A conclusion as the home page draws it.</summary>
public sealed record HomeLine(Conclusion Conclusion, HomePlace Place, HomeTone Tone, string Text, string? Detail)
{
    public string Line => Words.Join(Text, Detail);
}

public static class HomeConclusions
{
    public static HomePlace Place(ConclusionLevel level, ConclusionObjectKind kind) => (level, kind) switch
    {
        (ConclusionLevel.NeedsYou, _) => HomePlace.Card,
        (ConclusionLevel.TellsWhy or ConclusionLevel.Handled, ConclusionObjectKind.Network) => HomePlace.Network,
        (ConclusionLevel.TellsWhy or ConclusionLevel.Handled, ConclusionObjectKind.Node or ConclusionObjectKind.Group) => HomePlace.Node,
        (ConclusionLevel.TellsWhy, ConclusionObjectKind.Site) => HomePlace.Service,
        (ConclusionLevel.TellsWhy, _) => HomePlace.BelowCard,
        _ => HomePlace.None,
    };

    public static HomeTone Tone(ConclusionLevel level) => level switch
    {
        ConclusionLevel.NeedsYou or ConclusionLevel.TellsWhy => HomeTone.Orange,
        ConclusionLevel.Handled => HomeTone.Gray,
        _ => HomeTone.None,
    };

    /// <summary>What needs the user is notified, unless it was told before and came back.</summary>
    public static bool Notifies(ConclusionLevel level, bool quiet) => level == ConclusionLevel.NeedsYou && !quiet;

    /// <summary>The conclusions on the page in the kernel's order; those about another network than the current one stay off.</summary>
    public static List<HomeLine> Lines(IReadOnlyList<Conclusion> conclusions, string? current, Func<string, string?>? network = null)
    {
        var o = new List<HomeLine>();
        foreach (var c in conclusions)
        {
            var place = Place(c.Level, c.Object.Kind);
            if (place == HomePlace.None) continue;
            if (c.Object.Kind == ConclusionObjectKind.Network && c.Object.Name.Length > 0 && current is not null && c.Object.Name != current) continue;
            o.Add(Line(c, place, network));
        }
        return o;
    }

    public static HomeLine Line(Conclusion c, HomePlace place, Func<string, string?>? network = null)
    {
        string headline = ConclusionText.Headline(c, network);
        return c.Level == ConclusionLevel.Handled
            ? new(c, place, Tone(c.Level), ConclusionText.Handled(headline, c.Action), null)
            : new(c, place, Tone(c.Level), headline, ConclusionText.Detail(c, network));
    }
}

/// <summary>How an address family does on this network.</summary>
public enum FamilyState
{
    /// <summary>No flow went this way.</summary>
    Unused,
    Ok,
    Unreachable,
    /// <summary>Unreachable, and the kernel goes another way: not a problem.</summary>
    Handled,
}

/// <summary>Where a row's round trip comes from.</summary>
public enum RttSource { Unseen, Session, Connect, Probe }

public sealed record HomeNetwork
{
    public NetworkIdentity? Identity { get; init; }
    public string? Name { get; init; }
    public FamilyState Ipv4 { get; init; }
    public FamilyState Ipv6 { get; init; }
    /// <summary>Direct TCP connecting, against its reference.</summary>
    public Measure? Direct { get; init; }
    /// <summary>Direct's share of all bytes; null without traffic.</summary>
    public double? Share { get; init; }
    public ulong TcpFlows { get; init; }
    public ulong UdpFlows { get; init; }
}

/// <summary>A group the rules chose with the node it used, or a node they chose themselves.</summary>
public sealed record NodeRow
{
    public string? Group { get; init; }
    public required string Node { get; init; }
    /// <summary>The node UDP went to, when it is another one.</summary>
    public string? UdpNode { get; init; }
    public ulong TcpFlows { get; init; }
    public ulong UdpFlows { get; init; }
    /// <summary>Of all bytes, direct's included.</summary>
    public double Share { get; init; }
    public Measure? Rtt { get; init; }
    public RttSource Source { get; init; }
    public Measure? UdpRtt { get; init; }
    public RttSource UdpSource { get; init; }
    /// <summary>When it was tested, for <see cref="RttSource.Probe"/>.</summary>
    public ulong TestedAtMs { get; init; }
    public ulong UdpTestedAtMs { get; init; }
}

public sealed record HomeService
{
    public required string Name { get; init; }
    public string? Outbound { get; init; }
    public ulong Flows { get; init; }
    public IReadOnlyList<(InsightStage Stage, Measure Measure)> Stages { get; init; } = [];
    /// <summary>Set when the kernel calls it a domain rather than an old catalog entry.</summary>
    public string? Domain { get; init; }
    /// <summary>What the site calls itself.</summary>
    public string? SiteName { get; init; }
    public string Label => SiteName ?? Domain ?? Words.HistoricalSite(Name);
    public Measure? FirstDownload => Stages.FirstOrDefault(s => s.Stage == InsightStage.FirstDownload).Measure;
}

public static class Leaves
{
    /// <summary>The node a group uses now, through the groups in between; null when it is none.</summary>
    public static string? Leaf(this RuntimeState state, string group, Network network = Network.Tcp)
    {
        string? node = null;
        for (int i = 0; i < 8; i++)
        {
            var g = state.Groups.GetValueOrDefault(group);
            // UDP may go through another than the one chosen, which the group says once it knows the choice.
            string? chosen = state.Selectors.GetValueOrDefault(group) ?? g?.Tcp;
            if ((network == Network.Udp && chosen == g?.Tcp ? g?.Udp : chosen) is not { } next) return g is null ? node : null;
            node = group = next;
        }
        return node;
    }
}

public static class HomeLayers
{
    /// <summary>What was held first, where it was; then the rest in its own order.</summary>
    internal static List<T> Held<T>(IReadOnlyList<T> all, IReadOnlyList<string> held, Func<T, string> id) =>
        held.Count == 0 ? [.. all] : [.. held.SelectMany(h => all.Where(x => id(x) == h)), .. all.Where(x => !held.Contains(id(x)))];

    private const int ShownRows = 3;

    private static ulong Bytes(InsightCarried c) => c.UpBytes + c.DownBytes;
    private static ulong Bytes(InsightOutbound o) => Bytes(o.Tcp) + Bytes(o.Udp);
    private static ulong Sum<T>(IEnumerable<T> items, Func<T, ulong> value) => items.Aggregate(0UL, (n, x) => n + value(x));

    /// <summary>Bytes through every outbound but block: what shares are of.</summary>
    private static ulong AllBytes(HomeInput input) => Sum((input.Outbounds?.Outbounds ?? []).Where(o => input.RoleOf(o.Outbound) != Role.Block), Bytes);

    public static HomeNetwork Network(HomeInput input)
    {
        var id = input.Info?.Network;
        var rows = input.Services?.Rows ?? [];
        bool Used(InsightFamily family) => rows.Any(r => r.Key.Family == family && r.Counts.Flows > r.Counts.Failed);
        var v6 = input.Conclusions.FirstOrDefault(c => c.Kind == ConclusionKind.Ipv6Unreachable && c.Object.Kind == ConclusionObjectKind.Network
            && (c.Object.Name.Length == 0 || c.Object.Name == id?.Id));
        var directs = (input.Outbounds?.Outbounds ?? []).Where(o => input.RoleOf(o.Outbound) == Role.Direct).ToList();
        ulong total = AllBytes(input);
        return new()
        {
            Identity = id,
            Name = id is null ? null : input.NetworkName(id.Id) ?? NetworkNames.Label(id),
            Ipv4 = Used(InsightFamily.Ipv4) ? FamilyState.Ok : FamilyState.Unused,
            Ipv6 = v6 is not null ? v6.Level == ConclusionLevel.Handled ? FamilyState.Handled : FamilyState.Unreachable
                : Used(InsightFamily.Ipv6) ? FamilyState.Ok : FamilyState.Unused,
            Direct = Measure.Of(directs.FirstOrDefault()?.Connect),
            Share = total == 0 ? null : Sum(directs, Bytes) / (double)total,
            TcpFlows = Sum(directs, d => d.Tcp.Flows),
            UdpFlows = Sum(directs, d => d.Udp.Flows),
        };
    }

    private sealed class Carried
    {
        public readonly Dictionary<string, ulong> Tcp = [], Udp = [];
        public ulong TcpFlows, UdpFlows, Bytes;
    }

    /// <summary>
    /// What a node takes: the round trip its connections saw, the same in every row that names
    /// it, or its last test while there is none.
    /// </summary>
    private static (Measure? Rtt, RttSource Source, ulong TestedAtMs) Reading(string node, InsightOutbound? stats, HomeInput input)
    {
        if (Measure.Of(stats?.NodeRtt) is { } rtt)
            return (rtt, stats!.RttSource switch { InsightRttSource.Session => RttSource.Session, InsightRttSource.Connect => RttSource.Connect, _ => RttSource.Unseen }, 0);
        return input.Latency.GetValueOrDefault(node) is { UnifiedMs: { } ms } tested ? (new(ms), RttSource.Probe, tested.TestedAtMs) : default;
    }

    /// <summary>The last test of every node: one made through a group was of the node it used.</summary>
    private static Dictionary<string, LatencyResult> Tested(HomeInput input)
    {
        var tests = input.Latency.ToDictionary();
        foreach (string group in input.Runtime?.Groups.Keys ?? [])
            if (input.Latency.GetValueOrDefault(group) is { } test && test.Outbound != group
                && !(tests.GetValueOrDefault(test.Outbound)?.TestedAtMs >= test.TestedAtMs))
                tests[test.Outbound] = test;
        return tests;
    }

    /// <summary>
    /// The routes the rules chose, the most active first; in global mode the one everything
    /// goes through. A group is shown with the node it uses now, whichever carried its traffic
    /// before. Automatic groups without traffic lately fill in from their last test.
    /// </summary>
    public static List<NodeRow> Nodes(HomeInput input)
    {
        // Direct belongs to the network. An endpoint counts only where a group sent flows to
        // it, as an outbound the user chose.
        var outbounds = (input.Outbounds?.Outbounds ?? []).Where(o => input.RoleOf(o.Outbound) is not (Role.Direct or Role.Block)).ToList();
        // Of several reports on a node the one with the most samples stands, whole.
        var byName = outbounds.GroupBy(o => o.Outbound).ToDictionary(g => g.Key, g => g.MaxBy(o => o.NodeRtt?.Samples ?? 0)!);
        input = input with { Latency = Tested(input) };
        var groups = new Dictionary<string, Carried>();
        foreach (var o in outbounds)
            foreach (var r in o.Routes)
            {
                if (r.Group is null && input.RoleOf(o.Outbound) == Role.Endpoint) continue;
                if (!groups.TryGetValue(r.Group ?? "", out var a)) groups[r.Group ?? ""] = a = new();
                if (r.Tcp.Flows > 0) a.Tcp[o.Outbound] = a.Tcp.GetValueOrDefault(o.Outbound) + Bytes(r.Tcp) + 1;
                if (r.Udp.Flows > 0) a.Udp[o.Outbound] = a.Udp.GetValueOrDefault(o.Outbound) + Bytes(r.Udp) + 1;
                a.TcpFlows += r.Tcp.Flows;
                a.UdpFlows += r.Udp.Flows;
                a.Bytes += Bytes(r.Tcp) + Bytes(r.Udp);
            }
        static string? Top(Dictionary<string, ulong> m) => m.OrderByDescending(x => x.Value).ThenBy(x => x.Key, StringComparer.Ordinal).Select(x => x.Key).FirstOrDefault();
        ulong all = AllBytes(input);
        var rows = new List<(ulong Bytes, NodeRow Row)>();
        foreach (var (group, a) in groups)
        {
            string? Used(Dictionary<string, ulong> through, Rivulet.Control.Network network)
            {
                if (through.Count == 0) return null;
                if (input.Runtime is not { } state || !state.Groups.ContainsKey(group) && !state.Selectors.ContainsKey(group)) return Top(through);
                return state.Leaf(group, network);
            }
            if ((Used(a.Tcp, Rivulet.Control.Network.Tcp) ?? Used(a.Udp, Rivulet.Control.Network.Udp)) is not { } node) continue;
            string? udp = Used(a.Udp, Rivulet.Control.Network.Udp) is { } u && u != node ? u : null;
            var stats = byName.GetValueOrDefault(node);
            var udpStats = udp is null ? null : byName.GetValueOrDefault(udp);
            var (rtt, source, testedAt) = Reading(node, stats, input);
            var (udpRtt, udpSource, udpTestedAt) = udp is null ? default : Reading(udp, udpStats, input);
            rows.Add((a.Bytes, new()
            {
                Group = group.Length == 0 ? null : group, Node = node, UdpNode = udp, TcpFlows = a.TcpFlows, UdpFlows = a.UdpFlows,
                Share = all == 0 ? 0 : a.Bytes / (double)all, 
                Rtt = rtt, Source = source, TestedAtMs = testedAt, UdpRtt = udpRtt, UdpSource = udpSource, UdpTestedAtMs = udpTestedAt,
            }));
        }
        var shown = rows.OrderByDescending(r => r.Bytes).ThenBy(r => (r.Row.Group ?? "") + "›" + r.Row.Node, StringComparer.Ordinal).Select(r => r.Row).ToList();
        if (input.Runtime?.Mode == "global") return [.. shown.Take(1)];
        var present = shown.Select(r => r.Group).ToHashSet();
        // What is shown is counted by node: groups that share one leave room for the next.
        var nodes = shown.SelectMany(r => new[] { r.Node, r.UdpNode }).OfType<string>().ToHashSet();
        foreach (var (tag, g) in (input.Runtime?.Groups ?? new Dictionary<string, GroupStatus>()).OrderBy(g => g.Key, StringComparer.Ordinal))
        {
            if (g.Kind == GroupKind.Selector || present.Contains(tag) || input.Runtime!.Leaf(tag) is not { } member) continue;
            if (nodes.Count >= ShownRows && !nodes.Contains(member)) continue;
            var (rtt, source, testedAt) = Reading(member, byName.GetValueOrDefault(member), input);
            if (rtt is null) continue;
            nodes.Add(member);
            shown.Add(new() { Group = tag, Node = member, Rtt = rtt, Source = source, TestedAtMs = testedAt });
        }
        return shown;
    }

    private static readonly InsightStage[] ServiceStages = [InsightStage.Connect, InsightStage.NodeRtt, InsightStage.Site, InsightStage.FirstDownload];

    /// <summary>The services with the most completed flows, and how many there are in all.</summary>
    /// <param name="held">Those that keep their places.</param>
    public static (List<HomeService> Rows, int Count) Services(HomeInput input, int limit, IReadOnlyList<string> held)
    {
        var all = (input.Services?.Rows ?? []).Where(r => r.Key is { Name: not null, Kind: not InsightSubjectKind.Other })
            .GroupBy(r => r.Key.Name!).Select(g => (Name: g.Key, Rows: g.ToList(), Flows: Sum(g, r => r.Counts.Flows))).ToList();
        var rows = new List<HomeService>();
        foreach (var s in Held([.. all.OrderByDescending(s => s.Flows).ThenBy(s => s.Name, StringComparer.Ordinal)], held, s => s.Name).Take(limit))
        {
            // The figures of one path: the one it takes now, which may have carried nothing yet;
            // the busiest when the kernel cannot tell.
            string? outbound = input.Services!.Ways?.FirstOrDefault(w => w.Domain == s.Name)?.Outbound
                ?? s.Rows.Where(r => r.Key.Outbound is not null).GroupBy(r => r.Key.Outbound!)
                    .OrderByDescending(g => Sum(g, r => r.Counts.Flows)).ThenBy(g => g.Key, StringComparer.Ordinal).FirstOrDefault()?.Key;
            if (outbound is null) continue;
            var row = s.Rows.Where(r => r.Key.Outbound == outbound).MaxBy(r => r.Counts.Flows);
            bool domain = s.Rows.All(r => r.Key.Kind == InsightSubjectKind.Domain);
            rows.Add(new()
            {
                Name = s.Name, Outbound = outbound, Flows = s.Flows, Domain = domain ? s.Name : null, SiteName = domain ? s.Rows.FirstOrDefault(r => r.SiteName is not null)?.SiteName : null,
                Stages = [.. from stage in ServiceStages let x = row?.Stages.FirstOrDefault(x => x.Stage == stage) where x is not null select (stage, Measure.Of(x))],
            });
        }
        return (rows, all.Count);
    }
}

/// <summary>A row of the home page's two panels: a name, the ways that lead there and one reading.</summary>
public sealed record HomeEntry
{
    /// <summary>Stays the same while the figures change.</summary>
    public required string Id { get; init; }
    public required string Name { get; init; }
    public required string Title { get; init; }
    public string Subtitle { get; init; } = "";
    public Measure? Measure { get; init; }
    public RttSource Source { get; init; }
    /// <summary>The routes that lead to a node, the first one first.</summary>
    public IReadOnlyList<NodeRow> Routes { get; init; } = [];
    public HomeService? Service { get; init; }
    public IReadOnlyList<HomeLine> Notes { get; init; } = [];

    public bool Tested => Source == RttSource.Probe;
    public string Metric => Service is not null ? L.Get("TimeToFirstByte") : Tested ? Words.Test : L.Get("RoundTripTime");
    /// <summary>What the bar beside the figure shows: a test is not on the scale of round trips.</summary>
    public Measure? Bar => Tested ? null : Measure;
    public string? Comparison => Measure?.Reference is { } r ? L.Get("TypicalPrefix") + Format.Ms(r) : null;

    // A higher failure rate or a slower connection stage says nothing about the round trip
    // displayed next to it. Mark the object in that case.
    private bool DescribesReading(HomeLine line) =>
        Bar is not null && line is { Tone: HomeTone.Orange, Conclusion: { Kind: ConclusionKind.NodeSlow, Args: { } args } }
        && (args.GetValueOrDefault("outbound") ?? Name) == Name && args.GetValueOrDefault("stage") == InsightStage.NodeRtt.Name()
        && (args.GetValueOrDefault("states") ?? "").Split([',', ' ']).Contains(InsightState.Slower.Name());

    public bool HighlightReading => Notes.Any(DescribesReading);
    public bool FlagObject => Notes.Any(n => n.Tone == HomeTone.Orange && !DescribesReading(n));

    /// <summary>The notes that say more than the reading and its comparison already do.</summary>
    public IEnumerable<HomeLine> ExtraNotes => Notes.Where(n =>
    {
        var args = n.Conclusion.Args;
        bool same = DescribesReading(n) && args!.GetValueOrDefault("states") == InsightState.Slower.Name() && !args!.ContainsKey("failure_rate")
            && Equal("median_ms", Measure!.Median) && Equal("reference_median_ms", Measure.Reference);
        return !same;
        bool Equal(string name, double? value) =>
            double.TryParse(args!.GetValueOrDefault(name), System.Globalization.CultureInfo.InvariantCulture, out double v) && v == value;
    });
}

/// <summary>The home page's panels and footer, from what the kernel says.</summary>
public sealed record HomeReadings
{
    public IReadOnlyList<HomeEntry> Nodes { get; private init; } = [];
    public IReadOnlyList<HomeEntry> Services { get; private init; } = [];
    public int ServiceCount { get; private init; }
    public bool Direct { get; private init; }
    public bool Global { get; private init; }
    public HomeNetwork Network { get; private init; } = new();
    public IReadOnlyList<HomeLine> NetworkNotes { get; private init; } = [];
    /// <summary>The end of both panels' latency bars, in milliseconds.</summary>
    public double Limit { get; private init; }

    /// <param name="held">What keeps its place, by its id: what the pointer is over must not move.</param>
    public static HomeReadings Of(HomeInput input, int count, IReadOnlyList<string>? held = null)
    {
        held ??= [];
        var lines = HomeConclusions.Lines(input.Conclusions, input.Info?.Network?.Id, input.NetworkName);
        var nodeNotes = lines.Where(l => l.Place == HomePlace.Node
            || (l.Place == HomePlace.Card && l.Conclusion.Object.Kind is ConclusionObjectKind.Node or ConclusionObjectKind.Group)).ToList();
        // One row for a node, however many groups lead to it and whether streams or datagrams do.
        HomeEntry Entry(string name, IReadOnlyList<NodeRow> routes)
        {
            var first = routes[0];
            bool datagram = first.Node != name;
            var source = datagram ? first.UdpSource : first.Source;
            bool tcp = routes.Any(r => r.Node == name && r.TcpFlows > 0), udp = routes.Any(r => (r.UdpNode ?? r.Node) == name && r.UdpFlows > 0);
            string? transport = source == RttSource.Probe ? Format.Ago(datagram ? first.UdpTestedAtMs : first.TestedAtMs, input.Now) : !udp ? "TCP" : !tcp ? "UDP" : null;
            var groups = routes.Select(r => r.Group).OfType<string>().ToList();
            if (groups is [var only] && string.Equals(transport, only, StringComparison.OrdinalIgnoreCase)) transport = null;
            return new()
            {
                Id = "›" + name, Name = name, Title = name, Subtitle = Words.Join(groups.Count > 0 ? string.Join(L.Get("ListSeparator"), groups.Select(Rivulet.Nodes.GroupLabel)) : null, transport),
                Measure = datagram ? first.UdpRtt : first.Rtt, Source = source, Routes = routes,
                Notes = [.. nodeNotes.Where(n => n.Conclusion.Object is var o && (o.Kind == ConclusionObjectKind.Group ? groups.Contains(o.Name) : o.Name == name)).DistinctBy(n => n.Conclusion.Key)],
            };
        }
        string mode = input.Runtime?.Mode ?? "rule";
        var nodes = mode == "direct" ? [] : HomeLayers.Held<HomeEntry>([.. HomeLayers.Nodes(input)
            .SelectMany(r => new[] { (Name: r.Node, Route: r), (Name: r.UdpNode, Route: r) }).Where(x => x.Name is not null)
            .GroupBy(x => x.Name!, x => x.Route).Select(g => Entry(g.Key, [.. g]))], held, e => e.Id);
        var (sites, total) = HomeLayers.Services(input, count, held);
        var clashing = sites.GroupBy(s => s.Label).Where(g => g.Count() > 1).Select(g => g.Key).ToHashSet();
        var services = sites.Select(s => new HomeEntry
        {
            Id = s.Name, Name = s.Name, Title = s.Label, Measure = s.FirstDownload, Service = s,
            Subtitle = Words.Join(clashing.Contains(s.Label) ? s.Name : null, s.Outbound is { } o ? Rivulet.Nodes.Label(o, input.RoleOf(o)) : null),
            Notes = [.. lines.Where(l => l.Conclusion.Object.Kind == ConclusionObjectKind.Site && l.Conclusion.Object.Name == s.Name)],
        }).ToList();
        // One scale across both panels. What is not shown does not compress the readings.
        double longest = nodes.Take(count).Concat(services.Take(count)).Select(e => Math.Max(e.Bar?.Median ?? 0, e.Bar?.Reference ?? 0)).DefaultIfEmpty().Max();
        return new()
        {
            Nodes = nodes, Services = services, ServiceCount = total, Direct = mode == "direct", Global = mode == "global",
            Network = HomeLayers.Network(input), NetworkNotes = [.. lines.Where(l => l.Place == HomePlace.Network)],
            Limit = Math.Max(400, Math.Ceiling(longest / 100) * 100),
        };
    }
}
