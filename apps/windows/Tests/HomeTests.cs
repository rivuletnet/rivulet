using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

[Collection("clock")]
public class HomeTests
{
    /// <summary>The home page's readings from the sample, as the app builds them.</summary>
    private static async Task<(KernelStore Store, HomeModel Home)> Open(string? scene = null)
    {
        var kernel = new SampleKernel(scene, live: false);
        var store = new KernelStore(kernel);
        kernel.Start();
        store.Handle(new KernelSignal.Status(new ConnectionStatus.Open()));
        await store.Refresh();
        var home = new HomeModel(store);
        var loaded = new TaskCompletionSource();
        home.Changed += () => loaded.TrySetResult();
        home.Open();
        await loaded.Task.WaitAsync(TimeSpan.FromSeconds(5));
        return (store, home);
    }

    /// <summary>Reached, but not asked yet: it neither runs nor rests until it said so.</summary>
    [Fact]
    public async Task AKernelRunsOnlyOnceItSaidWhatItCarries()
    {
        var kernel = new SampleKernel(null, live: false);
        var store = new KernelStore(kernel);
        var seen = new System.Collections.Concurrent.ConcurrentQueue<(RunState State, bool Read)>();
        store.Changed += () => seen.Enqueue((store.State, store is { Info: not null, Runtime: not null, Config: not null, Capture: not null }));
        store.Start();
        await Sample.Until(() => store.Loaded);
        Assert.Equal(RunState.Running, store.State);
        Assert.Contains((RunState.Starting, false), seen);
        Assert.DoesNotContain((RunState.Running, false), seen);
    }

    [Fact]
    public async Task TheSampleReadsAsTheMacShowsIt()
    {
        var (store, home) = await Open();
        Assert.Equal(RunState.Running, store.State);
        Assert.Equal(["rule", "global", "direct"], store.Modes);
        var r = home.Readings(4);
        Assert.Equal("tokyo-naive", r.Nodes[0].Title);
        Assert.True(r.Nodes[0].HighlightReading);
        Assert.NotEmpty(r.Services);
        Assert.True(r.Limit >= 400);
        Assert.Equal(60, Traffic.Slots(home.Rates(TrafficRange.Minute), TrafficRange.Minute, Clock.Now).Length);
        Assert.True(home.Today.Down > home.Today.Up);
        Assert.Equal(home.Today.Down + home.Today.Up, home.TodayClasses.Total);
    }

    /// <summary>What the pointer is over keeps its place while the figures change; what is new comes after it.</summary>
    [Fact]
    public async Task WhatIsHeldKeepsItsPlace()
    {
        var (_, home) = await Open();
        var free = home.Readings(4);
        string[] nodes = [.. free.Nodes.Select(n => n.Id).Reverse()], services = [.. free.Services.Select(s => s.Id).Skip(1).Reverse()];
        home.Held = [.. nodes, .. services];
        var held = home.Readings(4);
        Assert.Equal(nodes, held.Nodes.Select(n => n.Id));
        Assert.Equal([.. services, free.Services[0].Id], held.Services.Select(s => s.Id));
        home.Held = [];
        Assert.Equal(free.Services.Select(s => s.Id), home.Readings(4).Services.Select(s => s.Id));
    }

    [Theory]
    [MemberData(nameof(Scenes))]
    public async Task EverySceneReads(string scene)
    {
        var (store, home) = await Open(scene);
        var r = home.Readings(4);
        Assert.Equal(scene == "direct", r.Direct);
        Assert.Equal(scene == "global", r.Global);
        Assert.True(r.Nodes.Concat(r.Services).All(e => e.Title.Length > 0 && !e.Subtitle.Contains('{')));
        Assert.Equal(r.Nodes.Count, r.Nodes.Select(n => n.Id).Distinct().Count());
        // The kernel of today tells sites by their domains.
        Assert.All(r.Services, e => Assert.Equal(e.Name, e.Service!.Domain));
    }

    /// <summary>The configuration does not have the nodes of a subscription; the running kernel does.</summary>
    [Fact]
    public async Task ConnectionsThroughASubscriptionsNodesGoThroughTheProxy()
    {
        var (store, _) = await Open();
        var input = new HomeInput
        {
            Roles = store.Summary.Roles,
            Runtime = store.Runtime! with { Subscriptions = new Dictionary<string, IReadOnlyList<SubscriptionNode>> { ["机场"] = [new() { Name = "日本 02", Protocol = "trojan" }] } },
        };
        OutboundStats Flows(string name, ulong active) => new() { Name = name, ActiveFlows = active, DownloadedBytes = 0, UploadedBytes = 0 };
        Assert.Equal("按出口 代理 6 · 直连 2", input.ActiveCaption([Flows("日本 02", 5), Flows("direct", 2), Flows("gone", 1), Flows("block", 0)]));
    }

    [Fact]
    public async Task TheSampleHasTheNamesTheKernelHas()
    {
        var (_, home) = await Open();
        var first = home.Readings(4).Services[0];
        Assert.Equal(("YouTube", "youtube.com"), (first.Title, first.Service!.Domain));
    }

    [Fact]
    public void ASiteGoesByItsNameAndKeepsItsDomain()
    {
        HomeEntry Only(string kind, string? name)
        {
            var row = new
            {
                key = new { network = "n1", kind, name = "example.org", outbound = "hk" }, site_name = name, failure_rate = 0.0, stages = Array.Empty<object>(),
                counts = new { flows = 1, failed = 0, uploaded_bytes = 0, downloaded_bytes = 0 },
            };
            string json = JsonSerializer.Serialize(new { network = "n1", since_ms = 1, until_ms = 2, rows = new[] { row } });
            return Assert.Single(HomeReadings.Of(new() { Services = JsonSerializer.Deserialize<InsightServices>(json, Wire.Options) }, 4).Services);
        }
        Assert.Equal("example.org", Only("domain", null).Title);
        var named = Only("domain", "Named");
        Assert.Equal(("example.org", "example.org", "Named"), (named.Name, named.Service!.Domain, named.Title));
        // An old service of the same spelling is not the site.
        Assert.Equal("example.org（旧分类）", Only("service", "Named").Title);
    }

    /// <summary>Its group was given another node: the site goes there now, though nothing did yet.</summary>
    [Fact]
    public async Task ASiteStandsByTheWayItTakesNow()
    {
        var (store, home) = await Open();
        var before = home.Readings(4).Services[0];
        Assert.NotEmpty(before.Service!.Stages);
        var input = new HomeInput { Services = await store.Connection.Call(Methods.InsightServices, new InsightServicesQuery()) };
        input = input with { Services = input.Services! with { Ways = [new() { Domain = before.Name, Outbound = "elsewhere" }] } };
        var now = HomeReadings.Of(input, 4).Services[0];
        Assert.Equal((before.Name, "elsewhere", 0, null), (now.Name, now.Service!.Outbound, now.Service.Stages.Count, now.Measure));
    }

    /// <summary>What can send a site another way has the page read again, without waiting for its turn.</summary>
    [Fact]
    public async Task AnotherNodeHasTheSitesAskedAgain()
    {
        var sample = await Sample.Open();
        var home = new HomeModel(sample.Store);
        home.Open();
        int Asked() => sample.Asked.OfType<InsightServicesQuery>().Count();
        await Sample.Until(() => Asked() == 1);
        sample.Tell(new Notice.SelectorChanged { Generation = sample.Store.Info!.Generation, Data = new() { Group = "proxy", Member = "hk-naive" } });
        await Sample.Until(() => Asked() == 2);
        home.Dispose();
    }

    public static TheoryData<string> Scenes => [.. SampleKernel.Scenes];

    [Fact]
    public async Task EachSecondMovesTheChartOnceEvenWhenInsightIsReadAgain()
    {
        var sample = await Sample.Open();
        using var home = new HomeModel(sample.Store);
        var shown = new List<RatePoint?>();
        home.TrafficChanged += () => shown.Add(home.Current);
        await Sample.Next(on => home.Changed += on, home.Open);
        Assert.NotNull(Assert.Single(shown));
        ulong start = shown[0]!.Value.T;
        await Sample.Next(on => home.Changed += on, () =>
        {
            for (ulong i = 1; i <= 5; i++)
                sample.Tell(new Notice.TrafficTotal
                {
                    Generation = sample.Store.Info!.Generation,
                    Data = new() { TimeMs = start + i * 1000, IntervalMs = 1000, DownloadedBytes = i, UploadedBytes = 0 },
                });
        });
        Assert.Equal([1, 2, 3, 4, 5], shown.Skip(1).Select(p => p!.Value.Down));
        Assert.Equal(2, sample.Asked.OfType<InsightServicesQuery>().Count());
        Assert.Empty(sample.Asked.OfType<InsightTimelineQuery>());
    }

    [Fact]
    public async Task OpeningFromTheTrayWaitsForTheSharedHistoryAndReopeningCatchesUp()
    {
        var sample = await Sample.Open();
        sample.Late = "traffic.history";
        var tray = sample.Store.ShowTraffic("tray", true);
        sample.Late = null;
        using var home = new HomeModel(sample.Store);
        await Sample.Next(on => home.Changed += on, home.Open);
        Assert.True(tray.IsCompleted);
        Assert.NotNull(home.Current);
        Assert.Single(sample.Asked.OfType<TrafficQuery>(), q => q.Resolution == TrafficResolution.Second);
        await sample.Store.ShowTraffic("tray", false);
        Assert.NotNull(home.Current);
        home.Dispose();
        Assert.Null(home.Current);
        sample.Kernel.Second(10, sample.Kernel.Minute);
        await Sample.Next(on => home.TrafficChanged += on, home.Open);
        Assert.Equal(SampleKernel.RecordedAtMs + 10_000, home.Current?.T);
    }

    [Fact]
    public async Task ActionsChangeTheStateAndShowItAtOnce()
    {
        var (store, _) = await Open();
        var select = store.Select("proxy", "hk-naive");
        Assert.Equal("hk-naive", store.Selected("proxy"));
        await select;
        await store.LoadState();
        Assert.Equal("hk-naive", store.Selected("proxy"));
        await store.SetMode("global");
        Assert.Equal("global", store.Mode);
        await store.SetSystemProxy(true);
        Assert.Equal((true, true, "mixed-in"), (store.CaptureLook!.SystemProxy.On, store.CaptureLook.Tun.On, store.Capture!.Desired.Inbound));
        var began = store.ActiveSince;
        Assert.NotNull(began);
        Assert.True(await store.SetRunning(false));
        Assert.Null(store.ActiveSince);
        Assert.Equal(RunState.Stopped, store.State);
        Assert.Null(store.CaptureLook);
        Assert.True(await store.SetRunning(true));
        Assert.True(store.ActiveSince > began);
    }

    /// <summary>What carried the group's traffic a moment ago is not what it uses.</summary>
    [Fact]
    public async Task AGroupShowsTheNodeItUsesNow()
    {
        var (store, home) = await Open();
        NodeRow Row() => home.Readings(9).Nodes.Select(n => n.Routes[0]).First(r => r.Group == "proxy");
        Assert.Equal(("tokyo-naive", false), (Row().Node, Row().Source == RttSource.Probe));
        await store.Select("proxy", "us-naive");
        Assert.Equal("us-naive", Row().Node);
        Assert.Equal(home.Readings(9).Nodes.Count, home.Readings(9).Nodes.Select(n => n.Name).Distinct().Count());
        // UDP takes another member when the one chosen carries none.
        var state = store.Runtime!;
        state = state with
        {
            Groups = new Dictionary<string, GroupStatus>(state.Groups) { ["proxy"] = state.Groups["proxy"] with { Tcp = "us-naive", Udp = "tokyo-snell6" } },
        };
        Assert.Equal(("us-naive", "tokyo-snell6"), (state.Leaf("proxy"), state.Leaf("proxy", Network.Udp)));
        // Before the group knows of the choice.
        state = state with { Selectors = new Dictionary<string, string>(state.Selectors) { ["proxy"] = "hk-naive" } };
        Assert.Equal("hk-naive", state.Leaf("proxy", Network.Udp));
    }

    [Fact]
    public void AGroupWithoutUdpDoesNotShowItsPreviousUdpNode()
    {
        var input = Carried(("proxy", "previous", Network.Tcp), ("proxy", "old-udp", Network.Udp));
        Assert.Equal("old-udp", Assert.Single(HomeLayers.Nodes(input)).UdpNode);
        var current = Runtime(new() { ["proxy"] = Uses("auto", chosen: true), ["auto"] = Uses("current") });
        var row = Assert.Single(HomeLayers.Nodes(input with { Runtime = current }));
        Assert.Equal("current", row.Node);
        Assert.Null(row.UdpNode);
    }

    /// <summary>What the home page is made of when these groups carried traffic through these nodes, the first the most.</summary>
    private static HomeInput Carried(params (string Group, string Node, Network Network)[] routes)
    {
        InsightCarried none = new() { DownBytes = 0, UpBytes = 0, Flows = 0, Open = 0 };
        return new()
        {
            Now = Clock.Now, Runtime = Runtime([]),
            Outbounds = new()
            {
                Network = "n1", AtMs = 1,
                Outbounds = [.. routes.Select((r, i) =>
                {
                    var some = none with { DownBytes = (ulong)(routes.Length - i) * 10, Flows = 1 };
                    var (tcp, udp) = r.Network == Network.Tcp ? (some, none) : (none, some);
                    return new InsightOutbound { Outbound = r.Node, Routes = [new() { Group = r.Group, Tcp = tcp, Udp = udp }], Tcp = tcp, Udp = udp };
                })],
            },
        };
    }

    private static RuntimeState Runtime(Dictionary<string, GroupStatus> groups) =>
        JsonSerializer.Deserialize<RuntimeState>("""{"mode":"rule","selectors":{},"groups":{},"latency":{},"components":[]}""", Wire.Options)! with { Groups = groups };

    private static GroupStatus Uses(string member, bool chosen = false, string? udp = null) => new()
    {
        InUse = true, Kind = chosen ? GroupKind.Selector : GroupKind.Urltest, Manual = chosen, Members = udp is null ? [member] : [member, udp], Tcp = member, Udp = udp,
    };

    private static LatencyResult Test(string node, ulong ms, ulong ago = 0) => new() { Outbound = node, TestedAtMs = Clock.Now - ago, UnifiedMs = ms, Url = "" };

    private static HomeInput Reports(HomeInput input, params (InsightOutboundStage? Rtt, InsightRttSource? Source)[] of) => input with
    {
        Outbounds = input.Outbounds! with { Outbounds = [.. input.Outbounds.Outbounds.Zip(of, (o, r) => o with { NodeRtt = r.Rtt, RttSource = r.Source })] },
    };

    private static string[] Rows(HomeReadings r) => [.. r.Nodes.Select(n => $"{n.Title} | {n.Subtitle}")];

    /// <summary>A group in a group leads to the same node: one row, and the next node takes the place.</summary>
    [Fact]
    public void ANodeHasOneRowHoweverManyGroupsLeadToIt()
    {
        var nested = Carried(("节点选择", "香港 00", Network.Tcp), ("自动选择", "香港 01", Network.Tcp), ("影音", "东京 02", Network.Udp)) with
        {
            Runtime = Runtime(new() { ["节点选择"] = Uses("自动选择", chosen: true), ["自动选择"] = Uses("香港 01") }),
        };
        var r = HomeReadings.Of(nested, 2);
        Assert.Equal(["香港 01 | 节点选择、自动选择 · TCP", "东京 02 | 影音 · UDP"], Rows(r));
        Assert.Equal("节点选择", r.Nodes[0].Routes[0].Group);
        Assert.Equal(50.0 / 60, r.Nodes[0].Routes.Sum(x => x.Share), 6);
        // Two groups apart, one with streams and one with datagrams.
        Assert.Equal(["香港 01 | 影音、游戏"], Rows(HomeReadings.Of(Carried(("影音", "香港 01", Network.Tcp), ("游戏", "香港 01", Network.Udp)), 4)));
        // One group whose datagrams go elsewhere has a row for each.
        var split = Carried(("影音", "香港 01", Network.Tcp), ("影音", "东京 02", Network.Udp), ("工作", "东京 02", Network.Tcp)) with
        {
            Runtime = Runtime(new() { ["影音"] = Uses("香港 01", chosen: true, udp: "东京 02"), ["工作"] = Uses("东京 02", chosen: true) }),
        };
        Assert.Equal(["香港 01 | 影音 · TCP", "东京 02 | 影音、工作"], Rows(HomeReadings.Of(split, 4)));
    }

    /// <summary>What the pointer is over stays while the groups that lead there change.</summary>
    [Fact]
    public void ANodeKeepsItsPlaceWhileItsGroupsChange()
    {
        var before = HomeReadings.Of(Carried(("影音", "香港 01", Network.Tcp), ("游戏", "东京 02", Network.Udp), ("工作", "香港 01", Network.Udp)), 2);
        var after = HomeReadings.Of(Carried(("游戏", "东京 02", Network.Udp), ("工作", "香港 01", Network.Udp)), 2, [.. before.Nodes.Select(n => n.Id)]);
        Assert.Equal(before.Nodes.Select(n => n.Id), after.Nodes.Select(n => n.Id));
        Assert.Equal(["香港 01 | 工作 · UDP", "东京 02 | 游戏 · UDP"], Rows(after));
    }

    /// <summary>Of several reports on a node the most sampled one stands as a whole, before any test.</summary>
    [Fact]
    public void AReadingComesFromOneReport()
    {
        InsightOutboundStage Stage(double median, ulong samples, double usual) =>
            new() { MedianMs = median, P90Ms = median, Samples = samples, Reference = new() { MedianMs = usual, P90Ms = usual, Samples = 100 } };
        var input = Reports(Carried(("影音", "香港 01", Network.Tcp), ("工作", "香港 01", Network.Tcp), ("游戏", "香港 01", Network.Udp)),
            (null, null), (Stage(60, 8, 55), InsightRttSource.Connect), (Stage(45, 30, 50), InsightRttSource.Session)) with
        { Latency = new Dictionary<string, LatencyResult> { ["香港 01"] = Test("香港 01", 21) } };
        var row = Assert.Single(HomeReadings.Of(input, 4).Nodes);
        Assert.Equal((new Measure(45, 50, 30), RttSource.Session, "影音、工作、游戏"), (row.Measure, row.Source, row.Subtitle));
    }

    /// <summary>Connections went through the node, but none told its round trip: the figure is a test's, and the row says when.</summary>
    [Fact]
    public void AFigureOfATestSaysWhenThoughConnectionsWentThrough()
    {
        var input = Carried(("影音", "香港 01", Network.Tcp), ("游戏", "香港 01", Network.Udp)) with
        { Latency = new Dictionary<string, LatencyResult> { ["香港 01"] = Test("香港 01", 21) } };
        var row = Assert.Single(HomeReadings.Of(input, 4).Nodes);
        Assert.Equal((21, true, "影音、游戏 · 刚刚"), (row.Measure!.Median, row.Tested, row.Subtitle));
    }

    /// <summary>Groups at rest fill the places by node, each with its last test through whichever group.</summary>
    [Fact]
    public void GroupsAtRestFillThePlacesByNode()
    {
        var input = Carried() with
        {
            Runtime = Runtime(new() { ["A"] = Uses("香港 01"), ["B"] = Uses("A"), ["C"] = Uses("香港 02"), ["D"] = Uses("香港 03"), ["E"] = Uses("香港 04") }),
            Latency = new Dictionary<string, LatencyResult>
            {
                ["香港 01"] = Test("香港 01", 60, 60_000), ["A"] = Test("香港 01", 42), ["香港 02"] = Test("香港 02", 60, 60_000),
                ["香港 03"] = Test("香港 03", 60, 60_000), ["香港 04"] = Test("香港 04", 60, 60_000),
            },
        };
        var r = HomeReadings.Of(input, 4);
        Assert.Equal(["香港 01", "香港 02", "香港 03"], r.Nodes.Select(n => n.Title));
        Assert.Equal((42, true, null, "A、B · 刚刚"), (r.Nodes[0].Measure!.Median, r.Nodes[0].Tested, r.Nodes[0].Bar, r.Nodes[0].Subtitle));
    }

    /// <summary>A slow node is marked at its figure, whichever group the diagnosis is of; another node's is not.</summary>
    [Theory]
    [InlineData("香港 01", true)]
    [InlineData("东京 02", false)]
    public void ADiagnosisMarksTheFigureItIsAbout(string about, bool figure)
    {
        var note = new Conclusion
        {
            Key = "slow", Kind = ConclusionKind.NodeSlow, Level = ConclusionLevel.TellsWhy, Object = new() { Kind = ConclusionObjectKind.Group, Name = "游戏" }, SinceMs = 1, Text = "",
            Evidence = new() { Count = 1, FirstMs = 1, LastMs = 1 }, Scope = ConclusionScope.NodeInstance,
            Args = new Dictionary<string, string> { ["stage"] = InsightStage.NodeRtt.Name(), ["states"] = InsightState.Slower.Name(), ["group"] = "游戏", ["outbound"] = about, ["median_ms"] = "90", ["reference_median_ms"] = "40" },
        };
        var input = Reports(Carried(("影音", "香港 01", Network.Tcp), ("游戏", "香港 01", Network.Tcp)),
            (new() { MedianMs = 45, P90Ms = 58, Samples = 30 }, InsightRttSource.Connect), (null, null)) with { Conclusions = [note, note] };
        var row = Assert.Single(HomeReadings.Of(input, 4).Nodes);
        Assert.Equal((figure, !figure), (row.HighlightReading, row.FlagObject));
        Assert.Single(row.ExtraNotes);
    }

    [Fact]
    public async Task ATestMeasuresEveryMember()
    {
        var (store, _) = await Open();
        var test = store.Test("proxy");
        Assert.True(store.IsTesting("us-naive"));
        await test;
        Assert.False(store.IsTesting("us-naive"));
        Assert.Equal(LatencyTone.Slow, Latency.Tone(store.Measured("us-naive")));
        Assert.Equal(LatencyTone.Fast, Latency.Tone(store.Latency("proxy")));
    }

    private sealed record Expected(string key, string[] places, string tone, bool notify);

    /// <summary>Every client puts the kernel's conclusions in the same places.</summary>
    [Fact]
    public void ConclusionsGoWhereEveryClientPutsThem()
    {
        static T Read<T>(string name) => JsonSerializer.Deserialize<T>(File.ReadAllText(Path.Combine(AppContext.BaseDirectory, "conclusions", name)), Wire.Options)!;
        var held = Read<List<Conclusion>>("conclusions.list.json").ToDictionary(c => c.Key);
        foreach (var e in Read<List<Expected>>("expected.json"))
        {
            if (!held.TryGetValue(e.key, out var c)) continue;
            string place = HomeConclusions.Place(c.Level, c.Object.Kind) switch
            {
                HomePlace.BelowCard => "below_card",
                var p => p.ToString().ToLowerInvariant(),
            };
            var places = e.places.Where(p => p != "recent").DefaultIfEmpty("none");
            Assert.True(places.Contains(place), $"{e.key}: {place}, not {string.Join(", ", places)}");
            if (place != "none") Assert.Equal(e.tone, HomeConclusions.Tone(c.Level).ToString().ToLowerInvariant());
            Assert.Equal(e.notify, HomeConclusions.Notifies(c.Level, c.Quiet == true));
            Assert.DoesNotContain("{", ConclusionText.Headline(c));
        }
    }
}

[CollectionDefinition("clock", DisableParallelization = true)]
public class ClockCollection;
