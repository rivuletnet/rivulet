using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>One made-up day behind every answer of the insight, so what one view says another says too. The same every time.</summary>
internal sealed class SampleDay
{
    /// <summary>Nothing wrong; hundreds of nodes, sites and long names; a kernel that has seen nothing yet. The usual one has a node slower than usual and a site that fails.</summary>
    public static readonly string[] Scenes = ["calm", "many", "empty"];

    /// <param name="Down">Megabytes of 24 hours.</param>
    /// <param name="Away">From this far to the site, in milliseconds.</param>
    private sealed record Site(string Key, string[] Hosts, int App, string Exit, int Flows, double Down, double Up, double Away, double Processing, int Failed = 0, bool Udp = false, string? Silent = null)
    {
        public SiteKey Known => Of(Key);
        public static SiteKey Of(string key) => new() { Key = key, Name = SampleSites.Names.GetValueOrDefault(key) };
    }

    private const string Home = "n-home", Direct = "direct", Long = "日本 东京 IEPL 专线 02 | 流媒体解锁 | 1.5x";
    private const ulong Minute = Traffic.MinuteMs, Hour = 60 * Minute, Day = 24 * Hour;
    private const double Mega = 1_048_576;

    public static readonly NetworkIdentity Office = new() { Id = "n-office", Gateway = "10.0.0.1", Kind = NetworkKind.Wifi, Name = "公司", NameSource = NetworkNameSource.User, WifiName = "office" };

    private static readonly (string Key, string Path, FlowOriginKind Kind)[] Apps =
    [
        ("msedge.exe", @"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe", FlowOriginKind.App), ("player.exe", @"C:\Program Files\Sample\player.exe", FlowOriginKind.App),
        ("powershell.exe", @"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe", FlowOriginKind.App), ("music.exe", @"C:\Program Files\Sample\music.exe", FlowOriginKind.App),
        ("svchost.exe", @"C:\Windows\System32\svchost.exe", FlowOriginKind.System), ("mail.exe", @"C:\Program Files\Sample\mail.exe", FlowOriginKind.App),
    ];

    private readonly bool _bad, _past;
    private readonly string _main;
    private readonly List<Site> _sites;
    private readonly ulong _start = Clock.Now;
    /// <summary>When the slow stretch began.</summary>
    private readonly ulong _began;

    public IReadOnlyList<string> Nodes { get; }
    public IReadOnlyList<Flow> Flows { get; }
    public string Main => _main;
    /// <summary>The way a site goes, by one of its hosts with or without the port.</summary>
    public string Exit(string target) => _sites.Find(s => s.Key == target.Split(':')[0] || s.Hosts.Contains(target.Split(':')[0]))?.Exit ?? _main;

    /// <param name="scene">One of <see cref="Scenes"/>.</param>
    public SampleDay(string? scene)
    {
        bool many = scene == "many";
        _bad = scene is null;
        _past = scene is null or "many";
        _began = _start - 38 * Minute;
        _main = many ? "🇯🇵 " + Long : "tokyo-naive";
        string[] few = [_main, "tokyo-snell6", "hk-naive", "sg-naive", "us-naive"];
        Nodes = many ? [.. few, .. Enumerable.Range(1, 360).Select(i => $"香港 {i:000} · IEPL 专线 | 倍率 {i % 4 + 1}x")] : few;
        List<Site> sites =
        [
            new("youtube.com", ["www.youtube.com", "rr3---sn-example.googlevideo.com", "i.ytimg.com"], 0, _main, 23, 14_950, 400, 39, 88, Udp: true),
            new("netflix.com", ["www.netflix.com", "ipv4-c001.nflxvideo.net"], 1, _main, 12, 9_010, 82, 58, 89),
            new("github.com", ["github.com", "api.github.com"], 2, _main, 31, 3_170, 400, 108, 87, _bad ? 13 : 0),
            new("google.com", ["www.google.com", "fonts.gstatic.com"], 0, _main, 25, 1_430, 205, 31, 69),
            new("discord.com", ["gateway.discord.gg", "cdn.discordapp.com"], 0, _main, 11, 614, 113, 80, 87, _bad ? 3 : 0),
            new("bilibili.com", ["upos-sz-mirrorali.bilivideo.com", "api.bilibili.com"], 0, Direct, 16, 6_250, 96, 24, 28, Silent: "data.bilibili.com"),
            new("apple.com", ["gateway.icloud.com", "configuration.apple.com", "swscan.apple.com"], 4, Direct, 35, 4_700, 1_130, 22, 26),
            new("qq.com", ["short.weixin.qq.com", "mmbiz.qpic.cn"], 0, Direct, 18, 720, 310, 18, 22),
            new("telegram.org", ["web.telegram.org"], 0, "tokyo-snell6", 13, 980, 140, 44, 31, Udp: true),
            new("openai.com", ["api.openai.com"], 2, "hk-naive", 8, 210, 36, 52, 260),
            new("example.org", ["news.example.org"], 0, Direct, 6, 96, 4, 150, 40),
        ];
        if (many)
            sites.AddRange(Enumerable.Range(1, 300).Select(i => new Site($"a-rather-long-site-name-{i}.example.com", [$"cdn-{i}.edge.a-rather-long-site-name-{i}.example.com"], i % 6,
                Nodes[i % Nodes.Count], 1 + i % 5, 40.0 / i, 4.0 / i, 30 + i % 90, 20)));
        _sites = scene == "empty" ? [] : sites;
        Flows = [.. Made()];
    }

    /// <summary>What the kernel's own state says of it: the flows, the networks and the nodes of the usual group.</summary>
    public void Fill(JsonObject answers, bool own)
    {
        foreach (var (name, flows) in new[] { ("flows.list", Flows.Where(f => f.State == FlowState.Established)), ("flows.list.closed", Flows.Where(f => f.State == FlowState.Closed)), ("flows.list.rejected", Flows.Where(f => f.State == FlowState.Rejected)) })
        {
            var list = flows.OrderByDescending(f => f.EndedMs).Select(f => Wired(f)).ToArray();
            answers[name] = new JsonObject { ["total"] = list.Length, ["flows"] = new JsonArray(list) };
        }
        answers["stats.get"]!["active_flows"] = Flows.Count(f => f.State == FlowState.Established);
        if (answers["daemon.info"]!["network"]?.DeepClone() is { } here) answers["network.list"] = new JsonArray(here, Wired(Office));
        // The home page's scenes have groups of their own.
        if (own && answers["state.get"] is { } state)
        {
            state["groups"]!["proxy"] = Wired(new GroupStatus { InUse = true, Kind = GroupKind.Selector, Manual = true, Members = Nodes, Tcp = _main, Udp = _main });
            state["selectors"]!["proxy"] = _main;
        }
    }

    private static JsonNode Wired<T>(T value) => JsonSerializer.SerializeToNode(value, Wire.Options)!;

    /// <summary>What a question about the day is answered with; null for any other.</summary>
    public JsonNode? Answer(object? question) => question switch
    {
        InsightOverviewQuery q => Wired(Overview(q)),
        InsightProblemsQuery q => Wired(new InsightProblems { AtMs = Clock.Now, Problems = Problems(q.NetworkId) }),
        InsightProblemQuery q => Wired(Problem(q.Id)),
        InsightSitesQuery q => Wired(Visited(q)),
        InsightSiteQuery q => Wired(One(q)),
        InsightOutboundUsageQuery q => Wired(Outbounds(q)),
        InsightOriginsQuery q => Wired(Origins(q)),
        InsightAppsQuery q => Wired(App(q)),
        _ => null,
    };

    // Times

    private double Usual(string exit) => exit == _main ? 74 : exit switch { Direct => 0, "hk-naive" => 45, "tokyo-snell6" => 70, _ => 60 + exit.Sum(c => c) % 90 };
    private bool Slowed(string exit) => _bad && exit == _main;
    private double Trip(string exit) => Slowed(exit) ? 310 : Usual(exit);
    private InsightCondition Of(string exit) => Slowed(exit) ? InsightCondition.Slow : InsightCondition.Fine;
    private InsightCondition Of(Site site) => !Slowed(site.Exit) ? InsightCondition.Fine : site.Failed > 5 ? InsightCondition.Failing : InsightCondition.Slow;
    private static InsightMeasure Time(double value, double usual) => new() { Enough = true, NowMs = value, Samples = 64, UsualHighMs = usual * 1.3, UsualLowMs = usual * 0.85, UsualMs = usual };
    private static readonly InsightMeasure Unknown = new() { Enough = false, Samples = 0 };
    private static double Rest(Site site) => site.Away + site.Processing;

    // Traffic

    private static ulong Bytes(double megabytes) => (ulong)(megabytes * Mega);
    private static double Share(ulong since, ulong until) => (double)(until - since) / Day;

    /// <summary>A day's shape, so that the bars of any period add up to its total.</summary>
    private static double Weight(ulong start, ulong length)
    {
        double hour = Format.Local(start).Hour, quarter = start / 900_000;
        double shape = hour < 7 ? 0.05 : 0.35 + 0.65 * Math.Exp(-Math.Pow((hour - 21.5) / 3.4, 2)) + 0.25 * Math.Exp(-Math.Pow((hour - 11) / 2.2, 2));
        return Math.Max(0.01, shape * (0.72 + 0.28 * Math.Sin(quarter * 1.7) + 0.2 * Math.Sin(quarter * 0.61))) * length;
    }

    private InsightOverview Overview(InsightOverviewQuery q)
    {
        ulong until = q.UntilMs ?? Clock.Now, since = q.SinceMs ?? until - Day, count = q.Bars ?? 96, length = (until - since) / count, first = until - length * count;
        var weights = Enumerable.Range(0, (int)count).Select(i => Weight(first + (ulong)i * length, length)).ToList();
        double sum = weights.Sum(), scale = Share(since, until) * (q.NetworkId == Office.Id ? 0.2 : 1);
        var ways = _sites.GroupBy(s => s.Exit).Select(g => (Exit: g.Key, Down: g.Sum(s => s.Down), Up: g.Sum(s => s.Up))).OrderByDescending(w => w.Down).ToList();
        List<InsightBar> bars =
        [
            .. weights.Select((w, i) => new InsightBar
            {
                StartMs = first + (ulong)i * length, DurationMs = length, DownloadedBytes = Bytes(ways.Sum(x => x.Down) * w / sum * scale), UploadedBytes = Bytes(ways.Sum(x => x.Up) * w / sum * scale),
                Outbounds = [.. ways.Select(x => new InsightOutboundBytes { Outbound = x.Exit, DownloadedBytes = Bytes(x.Down * w / sum * scale), UploadedBytes = Bytes(x.Up * w / sum * scale) })],
            }),
        ];
        return new()
        {
            Apps = (ulong)_sites.Select(s => s.App).Distinct().Count(), AtMs = Clock.Now, Bars = bars, DownloadedBytes = Sum(bars, b => b.DownloadedBytes), UploadedBytes = Sum(bars, b => b.UploadedBytes),
            Flows = (ulong)_sites.Sum(s => s.Flows) * 40, FlowsKeptSinceMs = Clock.Now - 6 * Hour, Outbounds = (ulong)ways.Count, Sites = (ulong)_sites.Count, SinceMs = first, UntilMs = until,
        };
    }

    private static ulong Sum<T>(IEnumerable<T> all, Func<T, ulong> of) => all.Aggregate(0UL, (n, x) => n + of(x));

    private InsightSiteUsage Usage(Site site, double share = 1) => new()
    {
        Condition = Of(site), DownloadedBytes = Bytes(site.Down * share), UploadedBytes = Bytes(site.Up * share), Failed = (ulong)site.Failed, Flows = (ulong)(site.Flows * 40 * share), Outbound = site.Exit,
        Problem = Of(site) == InsightCondition.Fine ? null : 1, Response = site.Flows < 3 ? Unknown : Time(Trip(site.Exit) + Rest(site), Usual(site.Exit) + Rest(site)), Site = site.Known,
    };

    private InsightSites Visited(InsightSitesQuery q)
    {
        ulong until = q.UntilMs ?? Clock.Now, since = q.SinceMs ?? until - Day;
        var list = _sites.Where(s => q.Outbound is null || s.Exit == q.Outbound).OrderBy(s => Of(s) == InsightCondition.Fine ? 1 : 0).ThenByDescending(s => s.Down).Select(s => Usage(s, Share(since, until))).ToList();
        return new() { AtMs = Clock.Now, SinceMs = since, UntilMs = until, Sites = [.. list.Take((int)(q.Limit ?? 100))], Total = (ulong)list.Count };
    }

    private static string Domain(string host) => string.Join('.', host.Split('.')[^2..]);

    private InsightSiteDetail One(InsightSiteQuery q)
    {
        var site = _sites.FirstOrDefault(s => s.Key == q.Site || s.Hosts.Any(h => h.EndsWith(q.Site, StringComparison.Ordinal))) ?? throw new RpcException(ErrorCode.NotFound, "no such site");
        InsightSegment Segment(InsightLeg leg, double value, double usual) => new() { Leg = leg, Enough = true, NowMs = value, Samples = 64, UsualHighMs = usual * 1.3, UsualLowMs = usual * 0.85, UsualMs = usual };
        InsightSiteOutbound Way(string exit, int i)
        {
            // One was never used for the site: nothing to say of it.
            bool known = i < 3;
            return new()
            {
                Outbound = exit, Condition = Of(exit), Current = i == 0 ? true : null, DownloadedBytes = 0, UploadedBytes = 0, Failed = i == 0 ? (ulong)site.Failed : 0,
                Failures = i == 0 && site.Failed > 0 ? [new() { Flows = (ulong)site.Failed, Stage = TimingStage.Connect }] : null, Flows = known ? (ulong)(site.Flows * (i == 0 ? 40 : 3)) : 0,
                Response = known ? Time(Trip(exit) + Rest(site), Usual(exit) + Rest(site)) : Unknown,
                Segments = known ? [.. exit == Direct ? [] : new[] { Segment(InsightLeg.Node, Trip(exit), Usual(exit)) }, Segment(InsightLeg.Site, site.Away, site.Away * 0.98), Segment(InsightLeg.Processing, site.Processing, site.Processing)] : null,
                Udp = exit switch { "sg-naive" => false, "hk-naive" => true, _ => null },
            };
        }
        var app = Apps[site.App];
        return new()
        {
            Apps = [new() { Key = app.Key, Kind = app.Kind, Name = app.Key, Flows = (ulong)site.Flows * 40, DownloadedBytes = Bytes(site.Down), UploadedBytes = Bytes(site.Up) }],
            AtMs = Clock.Now, SinceMs = Clock.Now - Day, UntilMs = Clock.Now, Domains = [.. site.Hosts.Select(Domain).Distinct().Order(StringComparer.Ordinal)], Group = site.Exit == Direct ? null : "proxy",
            Outbounds = [.. (site.Exit == Direct ? [site.Exit] : new[] { site.Exit }.Concat(Nodes.Where(n => n != site.Exit).Take(4))).Select(Way)],
            SlowIn = Of(site) == InsightCondition.Fine ? null : InsightLeg.Node, TestTarget = site.Hosts[0] + ":443", TestUrl = $"https://{site.Hosts[0]}/", Usage = Usage(site),
        };
    }

    private InsightOutboundUsage Outbounds(InsightOutboundUsageQuery q)
    {
        ulong now = Clock.Now;
        var groups = _sites.GroupBy(s => s.Exit).Where(g => q.Outbound is null || g.Key == q.Outbound).ToList();
        return new()
        {
            AtMs = now, SinceMs = now - Day, UntilMs = now, Curve = q.Outbound is { } one && groups.Count > 0 ? Curve(one, now - Day, now) : null,
            Outbounds =
            [
                .. groups.Select(g => new InsightOutboundUse
                {
                    Outbound = g.Key, Condition = Of(g.Key), Direct = g.Key == Direct ? true : null, DownloadedBytes = Bytes(g.Sum(s => s.Down)), UploadedBytes = Bytes(g.Sum(s => s.Up)), Failed = (ulong)g.Sum(s => s.Failed),
                    Flows = (ulong)g.Sum(s => s.Flows) * 40, Problem = Of(g.Key) == InsightCondition.Fine ? null : 1, Sites = (ulong)g.Count(), Time = g.Key == Direct ? Time(24, 25) : Time(Trip(g.Key), Usual(g.Key)), Udp = g.Key != _main,
                }).OrderByDescending(u => u.DownloadedBytes),
            ],
        };
    }

    /// <summary>Five-minute medians that step up when the slow stretch begins, with a gap overnight.</summary>
    private InsightCurve Curve(string exit, ulong since, ulong until, (ulong From, ulong To)? slow = null, double by = 310)
    {
        const ulong step = 5 * Minute;
        double usual = Usual(exit) == 0 ? 25 : Usual(exit);
        var (from, to) = slow ?? (Slowed(exit) ? (_began, ulong.MaxValue) : (ulong.MaxValue, ulong.MaxValue));
        var points = new List<InsightCurvePoint>();
        for (ulong start = since / step * step; start < until; start += step)
        {
            double wave = 1 + 0.07 * Math.Sin(start / step * 1.3) + 0.05 * Math.Sin(start / step * 0.37);
            bool quiet = until - since > 12 * Hour && start / Hour % 24 == (since / Hour + 8) % 24;
            points.Add(new() { StartMs = start, DurationMs = step, MedianMs = quiet ? null : (start >= from && start < to ? by : usual) * wave });
        }
        return new() { Leg = exit == Direct ? InsightLeg.Site : InsightLeg.Node, Outbound = exit, Points = points, UsualHighMs = usual * 1.3, UsualLowMs = usual * 0.85, UsualMs = usual };
    }

    private InsightOrigins Origins(InsightOriginsQuery q)
    {
        ulong until = q.UntilMs ?? Clock.Now, since = q.SinceMs ?? until - Day;
        double share = Share(since, until);
        return new()
        {
            AtMs = Clock.Now, SinceMs = since, UntilMs = until, Supported = true,
            Origins =
            [
                .. _sites.GroupBy(s => s.App).Where(g => q.Kind is null || Apps[g.Key].Kind == q.Kind).Select(g => new InsightOrigin
                {
                    Key = Apps[g.Key].Key, Kind = Apps[g.Key].Kind, Name = Apps[g.Key].Key, DownloadedBytes = Bytes(g.Sum(s => s.Down) * share), UploadedBytes = Bytes(g.Sum(s => s.Up) * share),
                    Failed = (ulong)g.Sum(s => s.Failed), Flows = (ulong)(g.Sum(s => s.Flows) * 40 * share),
                    Sites = q.Sites == true ? [.. g.OrderByDescending(s => s.Down).Select(s => new InsightOriginSite { Site = s.Known, Condition = Of(s), Flows = (ulong)s.Flows * 40, DownloadedBytes = Bytes(s.Down * share), UploadedBytes = Bytes(s.Up * share) })] : null,
                }).OrderByDescending(o => o.DownloadedBytes).Take((int)(q.Limit ?? 100)),
            ],
        };
    }

    private InsightApps App(InsightAppsQuery q)
    {
        InsightCounts Counts(double down, double up, ulong flows) => new() { DownloadedBytes = Bytes(down), UploadedBytes = Bytes(up), Failed = 0, Flows = flows };
        var sites = _sites.Where(s => Apps[s.App].Key == q.App).ToList();
        ulong first = Clock.Now / Hour * Hour - 23 * Hour;
        var hours = Enumerable.Range(0, 24).Select(i => first + (ulong)i * Hour).Select(at => (At: at, Weight: Weight(at, Hour))).ToList();
        double sum = hours.Sum(h => h.Weight);
        return new()
        {
            Apps = [], AtMs = Clock.Now, SinceMs = first, UntilMs = Clock.Now, Supported = true, Unknown = Counts(0, 0, 0),
            Series = q.App is null ? null : [.. hours.Select(h => new InsightAppPoint { Daily = false, StartMs = h.At, Counts = Counts(sites.Sum(s => s.Down) * h.Weight / sum, sites.Sum(s => s.Up) * h.Weight / sum, 10) })],
        };
    }

    // Problems

    private List<InsightProblem> Problems(string? network)
    {
        if (!_past) return [];
        ulong now = Clock.Now;
        ulong At(int daysAgo, int hour, int minute) => Format.Unix(Format.Local(_start).Date.AddDays(-daysAgo).AddHours(hour).AddMinutes(minute).AddSeconds(12));
        InsightProblemMeasure Measure(InsightLeg leg, string? outbound, double value, double usual, bool slow = false) =>
            new() { Enough = true, Leg = leg, NowMs = value, Outbound = outbound, Samples = 60, Slow = slow ? true : null, UsualHighMs = usual * 1.3, UsualLowMs = usual * 0.85, UsualMs = usual };
        IReadOnlyList<InsightProblemSite> Hit(InsightCondition condition, ulong failed, params string[] keys) =>
        [
            .. keys.Select(k => _sites.First(s => s.Key == k)).Select(s => new InsightProblemSite
            {
                Site = s.Known, Condition = condition, Failed = failed, Flows = Math.Max(failed, (ulong)s.Flows), Response = Time(310 + Rest(s), Usual(s.Exit) + Rest(s)),
            }),
        ];
        IReadOnlyList<InsightAppBytes> Used(params (int App, double Mb)[] list) =>
            [.. list.Select(x => new InsightAppBytes { Key = Apps[x.App].Key, Kind = Apps[x.App].Kind, Name = Apps[x.App].Key, Flows = 40, DownloadedBytes = Bytes(x.Mb), UploadedBytes = Bytes(x.Mb / 20) })];
        InsightProblem Ended(ulong id, InsightProblemKind kind, ConclusionObjectKind of, string name, ulong from, ulong length, double mb, double up, ConclusionLevel level = ConclusionLevel.TellsWhy) => new()
        {
            Id = id, Kind = kind, Level = level, Object = new() { Kind = of, Name = name }, NetworkId = Home, StartedMs = from, EndedMs = from + length, LastMs = from + length, End = ConclusionEnd.Recovered,
            DownloadedBytes = Bytes(mb), UploadedBytes = Bytes(up), SitesTotal = 0,
        };
        List<InsightProblem> all =
        [
            Ended(2, InsightProblemKind.Slow, ConclusionObjectKind.Network, Home, At(1, 21, 10), 42 * Minute, 3310, 180) with
            {
                Apps = Used((3, 2100), (0, 900)), NetworkChangedMs = At(1, 21, 10) - 70_000, SlowIn = InsightLeg.Router, Sites = Hit(InsightCondition.Slow, 0, "youtube.com", "netflix.com", "bilibili.com"), SitesAffected = 3, SitesTotal = 3,
                Measures = [Measure(InsightLeg.Router, null, 86, 4, slow: true), Measure(InsightLeg.Broadband, Direct, 131, 26, slow: true), Measure(InsightLeg.Node, _main, 168, 74, slow: true)],
            },
            Ended(3, InsightProblemKind.Switched, ConclusionObjectKind.Group, "auto", At(1, 18, 33), 9_000, 21, 1, ConclusionLevel.Handled) with
            {
                Sites = Hit(InsightCondition.Fine, 0, "google.com"), SitesTotal = 1, Switch = new() { Failures = 3, From = "sg-naive", Group = "auto", To = "hk-naive" },
            },
            Ended(4, InsightProblemKind.Slow, ConclusionObjectKind.Node, "tokyo-snell6", At(1, 10, 28), 23 * Minute, 260, 9) with
            {
                Measures = [Measure(InsightLeg.Node, "tokyo-snell6", 262, 69, slow: true), Measure(InsightLeg.Node, "hk-naive", 47, 46)], Sites = Hit(InsightCondition.Slow, 0, "telegram.org"), SitesAffected = 1, SitesTotal = 1, SlowIn = InsightLeg.Node,
            },
            // Too brief to be told of: in no list.
            Ended(9, InsightProblemKind.Slow, ConclusionObjectKind.Site, "openai.com", At(1, 9, 2), 12_000, 1, 0.04, ConclusionLevel.RecordOnly) with
            {
                Site = Site.Of("openai.com"), Sites = Hit(InsightCondition.Slow, 0, "openai.com"), SitesAffected = 1, SitesTotal = 1,
            },
            Ended(5, InsightProblemKind.Failing, ConclusionObjectKind.Site, "example.org", At(2, 16, 4), 36 * Minute, 0, 0.04) with
            {
                Outbounds = [new() { Outbound = Direct, Flows = 14, Failed = 14 }, new() { Outbound = _main, Flows = 6, Failed = 6 }], Site = new() { Key = "example.org" }, Sites = Hit(InsightCondition.Failing, 20, "example.org"), SitesAffected = 1, SitesTotal = 1,
            },
            Ended(6, InsightProblemKind.Ipv6Unreachable, ConclusionObjectKind.Network, Home, At(3, 9, 0), At(2, 13, 40) - At(3, 9, 0), 900, 30, ConclusionLevel.Handled) with
            {
                Action = ConclusionAction.DialIpv4, Sites = Hit(InsightCondition.Fine, 0, "apple.com", "google.com"), SitesTotal = 2,
            },
            Ended(7, InsightProblemKind.CaptivePortal, ConclusionObjectKind.Network, Office.Id, At(4, 9, 12), 2 * Minute, 0, 0, ConclusionLevel.NeedsYou) with
            {
                Action = ConclusionAction.PortalDirect, End = ConclusionEnd.Cleared, NetworkId = Office.Id,
            },
            Ended(8, InsightProblemKind.Slow, ConclusionObjectKind.Node, Long, At(16, 22, 2), 29 * Minute, 410, 12) with
            {
                End = ConclusionEnd.NotInUse, Measures = [Measure(InsightLeg.Node, Long, 402, 96, slow: true), Measure(InsightLeg.Node, "hk-naive", 44, 46)], Sites = Hit(InsightCondition.Slow, 0, "netflix.com"), SitesAffected = 1, SitesTotal = 1, SlowIn = InsightLeg.Node,
            },
        ];
        if (_bad)
            all.Insert(0, Ended(1, InsightProblemKind.Slow, ConclusionObjectKind.Node, _main, _began, 0, 1141, 64) with
            {
                EndedMs = null, End = null, LastMs = now, Apps = Used((0, 640), (1, 410), (2, 38)), SlowIn = InsightLeg.Node, Sites = Hit(InsightCondition.Slow, 0, "youtube.com", "netflix.com", "github.com", "google.com", "discord.com"), SitesAffected = 5, SitesTotal = 5,
                Measures = [Measure(InsightLeg.Node, _main, 310, 74, slow: true), Measure(InsightLeg.Node, "hk-naive", 45, 46), Measure(InsightLeg.Node, "tokyo-snell6", 70, 69)],
            });
        return [.. all.Where(p => network is null || p.NetworkId == network)];
    }

    private InsightProblemDetail Problem(ulong id)
    {
        var problem = Problems(null).FirstOrDefault(p => p.Id == id) ?? throw new RpcException(ErrorCode.NotFound, "no such problem");
        ulong now = Clock.Now, from = problem.StartedMs, end = problem.EndedMs ?? now;
        InsightCurve? curve = null;
        if (problem.Kind == InsightProblemKind.Slow && problem.Measures?.FirstOrDefault(m => m.Slow == true) is { } slow)
        {
            curve = Curve(slow.Outbound ?? "router", from - 35 * Minute, Math.Min(now, end + 30 * Minute), (from, end), slow.NowMs ?? 300) with { Leg = slow.Leg };
            if (slow.Leg == InsightLeg.Router)
                curve = curve with { Outbound = null, UsualMs = 4, UsualLowMs = 3, UsualHighMs = 7, Points = [.. curve.Points.Select(p => p.StartMs >= from && p.StartMs < end ? p : p with { MedianMs = p.MedianMs / 20 })] };
        }
        ulong kept = (ulong)Flows.Count(f => f.EndedMs is { } at && at >= from && at <= end && (problem.Object.Kind != ConclusionObjectKind.Node || f.Route.Outbound == problem.Object.Name));
        return new() { Problem = problem, Curve = curve, Flows = end + 6 * Hour >= now ? kept : null };
    }

    // Connections

    private IEnumerable<Flow> Made()
    {
        ulong id = 5000;
        for (int n = 0; n < _sites.Count; n++)
        {
            var site = _sites[n];
            for (int i = 0; i < site.Flows; i++)
            {
                id++;
                string? silent = i % 4 == 3 ? site.Silent : null;
                bool failed = silent is not null || i % 2 == 0 && i / 2 < site.Failed, active = !failed && i % 5 < 2, udp = site.Udp && i % 3 == 0, direct = site.Exit == Direct;
                // Spread over the last five minutes, the failed ones among them; a few older.
                ulong ago = 3_000 + (ulong)((i * 37 + n * 11) % 280) * 1000 + (active && i % 10 == 0 ? 11 * Minute : 0), started = _start - ago;
                ulong? ended = active ? null : Math.Min(_start - 1000, started + (failed ? 10_000 : 4_000 + (ulong)(i % 6) * 9_000));
                double wobble = 1 + 0.12 * Math.Sin(id), node = Trip(site.Exit) * wobble, far = site.Away * wobble;
                var (down, up) = Speed(id, 0);
                ulong bytes = active ? down * 40 + 24_000 + (ulong)i * 91_000 : failed ? 0 : 6_000 + (ulong)(i * 7919 % 5_400_000);
                // One of them waited for its name.
                double? lookup = n == 0 && i == 4 ? 1960 : null;
                yield return Made(id, silent ?? site.Hosts[i / 2 % site.Hosts.Length], site.Known, site.App == 0 && i % 7 == 3 ? 2 : site.App, started) with
                {
                    EndedMs = ended, State = active ? FlowState.Established : FlowState.Closed, Network = udp ? Network.Udp : Network.Tcp, Sniff = new() { ElapsedMs = 1, Protocol = udp ? "quic" : "tls" },
                    DownloadRate = active ? down : 0, UploadRate = active ? up : 0, DownloadedBytes = bytes, UploadedBytes = bytes / 22 + 900,
                    End = active ? null : new() { Code = failed ? ReasonCode.OutboundTimeout : ReasonCode.FlowCompleted, Reason = failed ? FlowEndReason.Error : FlowEndReason.Completed },
                    Route = new()
                    {
                        Outbound = site.Exit, Reason = direct ? "rule 5 (cn sites)" : udp ? "rule 6 (udp)" : "final", Selectors = direct ? [] : [new() { Group = "proxy", Member = site.Exit }],
                    },
                    Timing = failed ? new() { FailedStage = silent is null ? TimingStage.Connect : TimingStage.Confirm, ResolveMs = 5 }
                        : new() { ConnectMs = direct ? far : node, FirstDownloadMs = (lookup ?? 0) + (direct ? 0 : node) + far + site.Processing, HandoffMs = (lookup ?? 0) + node * 2, RouteDnsMs = lookup, RoutingMs = lookup + 0.4, SlowIn = lookup is null ? null : InsightLeg.Dns, NodeRttMs = direct ? null : node, ProcessingMs = site.Processing, ResolveMs = 6, SiteMs = far, Wait = new() { DnsMs = lookup, NodeMs = direct ? null : node, ProcessingMs = site.Processing, SiteMs = far } },
                };
            }
        }
        if (_sites.Count == 0) yield break;
        // QUIC through a node that does not carry it: refused, and the app went on over TCP.
        yield return Made(++id, "www.youtube.com", _sites[0].Known, 0, _start - 12_000) with
        {
            EndedMs = _start - 12_000, State = FlowState.Rejected, Network = Network.Udp, Sniff = new() { ElapsedMs = 1, Protocol = "quic" }, Route = new() { Outbound = _main, Reason = "final" },
            Rejection = new() { Cause = RejectCause.Observation, Code = ReasonCode.RouteQuicUnreachable, Method = RejectMethod.Default, Reason = $"QUIC is unreachable through '{_main}' (observation 2)" },
        };
        for (int i = 0; i < 9; i++)
            yield return Made(++id, i % 3 == 0 ? "tracker.example.net" : "ads.example.com", new() { Key = i % 3 == 0 ? "example.net" : "example.com" }, 0, _start - 9_000 - (ulong)i * 29_000) with
            {
                EndedMs = _start - 9_000 - (ulong)i * 29_000, State = FlowState.Rejected, Route = new() { Outbound = "", Reason = "rule 4 (ads)" },
                Rejection = new() { Cause = RejectCause.Rule, Code = ReasonCode.RouteRuleRejected, Method = RejectMethod.Default, Params = Wire.Write(new { rule = 3, rule_name = "ads" }).Deserialize<Dictionary<string, JsonElement>>(), Reason = "rule 4 (ads)" },
            };
    }

    private static Flow Made(ulong id, string host, SiteKey site, int program, ulong started)
    {
        var app = Apps[program];
        return new()
        {
            Id = id, Destination = $"203.0.113.{id % 200}:443", DestinationFamily = InsightFamily.Ipv4, Domain = host, DomainSource = DomainSource.Request, RegistrableDomain = Domain(host), Generation = 52, Inbound = "tun-in",
            Network = Network.Tcp, NetworkId = Home, App = app.Key, Process = app.Path, Origin = new() { Key = app.Key, Kind = app.Kind, Name = app.Key }, Source = $"198.18.0.1:{40_000 + id % 20_000}", StartedMs = started,
            Target = new() { Host = host, Key = Domain(host), Kind = FlowTargetKind.Domain, Site = site }, State = FlowState.Established, Route = new() { Outbound = "", Reason = "" },
        };
    }

    /// <summary>One in four active connections moves something, and takes turns.</summary>
    public static (ulong Down, ulong Up) Speed(ulong id, ulong second)
    {
        ulong turn = (id * 7 + second / 9) % 11;
        if (turn >= 3) return (0, 0);
        double down = new[] { 2_400_000.0, 210_000, 18_000 }[turn] * (1 + 0.45 * Math.Sin(second * 0.9 + id));
        return ((ulong)down, (ulong)(down / (turn == 2 ? 3 : 38)));
    }
}
