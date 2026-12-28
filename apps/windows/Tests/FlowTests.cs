using Rivulet.Control;

namespace Rivulet.Tests;

[Collection("clock")]
public class FlowTests
{
    private static async Task<(Sample Sample, ConnectionsModel Model)> Open()
    {
        var sample = await Sample.Open();
        var model = new ConnectionsModel(sample.Store);
        await Sample.Next(a => model.Changed += a, model.Open);
        return (sample, model);
    }

    private static FlowRow? Row(ConnectionsModel model, ulong id) => model.Listing.Rows.Where(r => r.Id == id).MaxBy(r => r.Flow.StartedMs);

    [Fact]
    public async Task ADisconnectUsesTheReasonEvenAfterAnAnswer()
    {
        var (_, model) = await Open();
        var flow = model.Listing.Rows.First().Flow;
        var why = new Reason
        {
            Code = ReasonCode.FlowRelayFailed,
            Params = new Dictionary<string, System.Text.Json.JsonElement>
            {
                ["peer"] = Wire.Write("remote"), ["side"] = Wire.Write("download"), ["io_kind"] = Wire.Write("connection reset"),
            },
        };
        const string raw = "remote download: connection reset";
        var error = new FlowEndInfo { Reason = FlowEndReason.Error, Code = why.Code, Params = why.Params, Error = raw };
        Assert.Equal("远端 · 下载 · 连接被重置", FlowRow.Of(flow with { End = error }).Disconnect);
        Assert.Equal("远端 · 下载 · 连接被重置", FlowRow.Of(flow with { End = null, Detail = new() { Dropped = raw, DroppedReason = why } }).Disconnect);
    }

    /// <summary>It is asked where the connection went, and the result is that connection's alone.</summary>
    [Fact]
    public async Task AConnectionsTargetIsTested()
    {
        var (_, model) = await Open();
        var row = model.Listing.Rows.First(r => r.TestTarget?.EndsWith(":443", StringComparison.Ordinal) == true);
        await model.Test.Run(row.Key, row.TestTarget!);
        var found = model.Test.Of(row.Key)!;
        Assert.Equal((null, row.TestTarget![..^4], true), (model.Test.Testing, found.Host, found.Opens));
        Assert.StartsWith("能打开 ", found.Said);
        Assert.Null(model.Test.Of("another"));
        // One given up says nothing afterwards.
        var late = model.Test.Run("late", "example.com");
        model.Test.Forget();
        await late;
        Assert.Equal((null, null), (model.Test.Testing, model.Test.Tested));
        // A test connects over TCP: a game's own port over UDP does not answer it, a site over QUIC does.
        FlowRow Over(Network network, int port) => FlowRow.Of(row.Flow with { Network = network, Domain = "example.com", Destination = $"192.0.2.1:{port}" });
        Assert.Equal(("example.com:8080", "example.com:443", null), (Over(Network.Tcp, 8080).TestTarget, Over(Network.Udp, 443).TestTarget, Over(Network.Udp, 3478).TestTarget));
    }

    /// <summary>A number names another rule once the rules change; what is said is what the rule asked for then, or nothing more than the number.</summary>
    [Fact]
    public async Task ARuleIsTheOneOfItsTime()
    {
        var (sample, model) = await Open();
        var store = sample.Store;
        var rules = DeviceShape.List(store.Config!.Config, "rules").ToList();
        int at = rules.FindIndex(r => RuleText.Name(r) is null);
        string then = RuleText.Summary(rules[at]);
        FlowRow Row(string reason, ulong generation) => FlowRow.Of(model.Listing.Rows[0].Flow with { Rejection = null, Generation = generation, Route = new() { Outbound = "direct", Reason = reason } });
        var row = Row($"rule {at + 1}", store.Config.Generation);
        Assert.Equal(then, model.Rules.Condition(row));
        Assert.True(await new EditDesk(store).Run(RulesModel.Remove(RuleOrigin.List(store.Config)[0])));
        Assert.NotEqual(then, RuleText.Summary(DeviceShape.List(store.Config.Config, "rules").ElementAt(at)));
        // Not known at once, and until then nothing is made up.
        Assert.Null(model.Rules.Condition(row));
        await Sample.Until(() => model.Rules.Condition(row) == then);
        Assert.Equal($"规则 {at + 1} · {then}", Flows.Facts(row, 0, _ => null, rule: then).SelectMany(s => s.Facts).Single(f => f.Name == Flows.RuleFact).Value);
        sample.Refuses = p => p is ConfigQuery { Generation: 99_999 } ? "gone" : null;
        var gone = Row($"rule {at + 1}", 99_999);
        Assert.Null(model.Rules.Condition(gone));
        await Task.Delay(50);
        Assert.Null(model.Rules.Condition(gone));
        Assert.Null(model.Rules.Condition(Row($"rule {at + 1} (AI 服务)", row.Flow.Generation)));
        Assert.Null(model.Rules.Condition(Row("final", row.Flow.Generation)));
    }

    [Theory]
    [InlineData(" Example.com ", "example.com")]
    [InlineData("https://www.example.com/path", "www.example.com")]
    [InlineData("example.com/path", "example.com")]
    [InlineData("example", null)]
    [InlineData("example.com:443", null)]
    [InlineData("规则 4", null)]
    public void OnlyAHostThatIsSearchedForCanBeTested(string search, string? host) => Assert.Equal(host, Flows.Host(search));

    [Fact]
    public async Task AWayOutHasOneName()
    {
        var (sample, model) = await Open();
        var summary = sample.Store.Summary;
        Assert.Equal(("直连", "代理", "tokyo-naive", "拦截"), (summary.Label("direct"), summary.Label("proxy"), summary.Label("tokyo-naive"), summary.Label("block")));
        var direct = model.Listing.Rows.First(r => r.Flow.Route.Outbound == "direct" && r.Outcome != FlowOutcome.Refused);
        Assert.Equal("直连", direct.Exit);
        Assert.EndsWith("直连", direct.Way);
        Assert.True(direct.Matches("direct") && direct.Matches("直连"));
        model.Axis = FlowAxis.Exit;
        Assert.Contains(model.Listing.Groups, g => g.Point == new LinkPoint(LinkKey.Exit("direct"), "直连"));
        Assert.Equal("连接 example.com:443 走 直连", LogWords.Render(new Event.FlowOpened { Data = direct.Flow with { Destination = "example.com:443" } })!.Text);
        // A node may be called what a common group is called.
        var odd = new ConfigSummary(Wire.Write(new { nodes = new[] { new { name = "auto", type = "snell" } }, groups = new[] { new { name = "proxy", members = new[] { "auto" } } } }), sample.Store.Catalog);
        Assert.Equal(("auto", "代理"), (odd.Label("auto"), odd.Label("proxy")));
    }

    [Theory]
    [InlineData("rule 4 (AI 服务), 节点选择 selects 东京 01", "AI 服务")]
    [InlineData("rule 4", "规则 4")]
    [InlineData("final", "默认")]
    [InlineData("inferred route.lan_direct 192.0.2.0/24", "局域网直连")]
    [InlineData("explicit detour", "explicit detour")]
    public void ARouteReasonNamesItsRule(string reason, string expected) => Assert.Equal(expected, Flows.Rule(reason));

    [Theory]
    [InlineData("[2001:db8::1]:443", "2001:db8::1", "443")]
    [InlineData("192.0.2.1:53", "192.0.2.1", "53")]
    [InlineData("2001:db8::1", "2001:db8::1", "")]
    public void AnAddressSplits(string address, string host, string port) => Assert.Equal((host, port), FlowRow.Split(address));

    [Theory]
    [InlineData(ReasonCode.OutboundTimeout, null, true)]
    [InlineData(ReasonCode.TailscalePeerOffline, null, true)]
    [InlineData(ReasonCode.FlowRelayFailed, "app", false)]
    [InlineData(ReasonCode.FlowRelayFailed, "remote", true)]
    [InlineData(ReasonCode.FlowCompleted, null, false)]
    [InlineData(ReasonCode.OutboundCancelled, null, false)]
    public void OnlyTheFarSideFails(ReasonCode code, string? peer, bool failed) => Assert.Equal(failed, Flows.Failed(new()
    {
        Code = code, Reason = FlowEndReason.Error, Params = peer is null ? null : new Dictionary<string, System.Text.Json.JsonElement> { ["peer"] = Wire.Write(peer) },
    }));

    [Fact]
    public async Task WhatIsChosenOnTheLeftListsAsManyAsItCounts()
    {
        var (_, model) = await Open();
        var all = model.Listing;
        foreach (var view in Enum.GetValues<FlowScopeView>().Skip(1)) Assert.True(all.Count(view) > 0);
        Assert.Equal(all.Rows.Count, all.Count(FlowScopeView.All));
        Assert.Equal(all.Rows.OrderByDescending(r => r.Flow.StartedMs).Select(r => r.Id), all.Rows.Select(r => r.Id));
        foreach (var axis in Enum.GetValues<FlowAxis>())
        {
            model.Axis = axis;
            var groups = model.Listing.Groups;
            Assert.Equal(all.Rows.Count, groups.Sum(g => g.Count));
            model.Toggle(groups[0].Point);
            Assert.Equal(groups[0].Count, model.Listing.Rows.Count);
            // The others stay on the left, or there would be nothing to change to.
            Assert.Equal(groups, model.Listing.Groups);
            Assert.Equal(groups[0].Point, model.Subject);
            model.Toggle(groups[0].Point);
            Assert.Null(model.Subject);
        }
    }

    /// <summary>The icons of sites it fetches would outnumber the browser's connections.</summary>
    [Fact]
    public async Task TheKernelsOwnConnectionsShowWhenTheyAreAskedFor()
    {
        var (sample, model) = await Open();
        var before = model.Listing;
        var apps = before.Groups;
        FlowOrigin icons = new() { Key = "icons", Kind = FlowOriginKind.Rivulet };
        var user = before.Rows.First(r => r.Active).Flow;
        for (ulong i = 0; i < 50; i++)
            sample.Tell(new Notice.FlowOpened { Generation = 52, Data = user with { Id = 9000 + i, StartedMs = Clock.Now, Origin = icons, Process = null, App = null, DownloadRate = 1_000_000 } });
        model.Search = " ";
        Assert.Equal(before.Rows.Select(r => r.Id), model.Listing.Rows.Select(r => r.Id));
        Assert.Equal(before.Counts, model.Listing.Counts);
        Assert.Equal((before.Down, before.Up, before.Within.Count), (model.Listing.Down, model.Listing.Up, model.Listing.Within.Count));
        // Among the apps they are the last, however many there are, and not part of 全部.
        var own = LinkPoint.Of(icons);
        Assert.Equal([.. apps, new FlowGroup(own, 50)], model.Listing.Groups);
        Assert.Equal("Rivulet · 网站图标", own.Title);
        Assert.Equal(before.Rows.Count, model.Listing.Ungrouped);
        foreach (var axis in new[] { FlowAxis.Site, FlowAxis.Exit })
        {
            model.Axis = axis;
            Assert.Equal(before.Rows.Count, model.Listing.Groups.Sum(g => g.Count));
        }
        model.Toggle(own);
        Assert.Equal((50, 50), (model.Listing.Rows.Count, model.Listing.Count(FlowScopeView.Active)));
        Assert.All(model.Listing.Rows, r => Assert.Equal(own, r.Names.Source));
        model.Axis = FlowAxis.Source;
        Assert.Equal((before.Rows.Count, 50), (model.Listing.Ungrouped, model.Listing.Groups[^1].Count));
        model.Toggle(own);
        // The connections of a problem are all of them.
        model.Evidence = new("example.org", [.. before.Rows.Take(1), FlowRow.Of(user with { Id = 9000, Origin = icons })], false);
        Assert.Equal((2, 2), (model.Listing.Rows.Count, model.Listing.Ungrouped));
    }

    [Fact]
    public async Task OneOfEachKindCanHoldAtOnce()
    {
        var (_, model) = await Open();
        LinkPoint app = new(new(FlowAxis.Source, "msedge.exe", FlowOriginKind.App), "msedge.exe"), site = new(LinkKey.Site("youtube.com"), "YouTube");
        model.Toggle(app);
        model.Toggle(site);
        model.Toggle(new(LinkKey.Site("discord.com"), "Discord"));
        Assert.Equal(["msedge.exe", "Discord"], model.Filters.Select(f => f.Title));
        Assert.All(model.Listing.Rows, r => Assert.Equal(("msedge.exe", "Discord"), (r.Source, r.Site)));
        // What is chosen stays listed when nothing of it is left.
        model.Axis = FlowAxis.Site;
        model.Search = "netflix";
        Assert.Equal(("Discord", 0), (model.Listing.Groups[0].Point.Title, model.Listing.Groups[0].Count));
        int choices = model.Choices;
        model.Follow([site], FlowScopeView.Failed);
        Assert.True(model.Choices > choices);
        Assert.Equal((FlowScopeView.Failed, "", 1), (model.View, model.Search, model.Filters.Count));
    }

    [Fact]
    public async Task AListByRateDoesNotJumpUnderThePointer()
    {
        var (sample, model) = await Open();
        model.View = FlowScopeView.Active;
        model.Sort(FlowColumn.DownRate, ascending: false);
        model.Held = true;
        var before = model.Listing.Rows.Select(r => r.Id).ToList();
        sample.Tell(new Notice.Traffic
        {
            Generation = 52,
            Data = new() { Point = new() { TimeMs = Clock.Now, IntervalMs = 1000, DownloadedBytes = 0, UploadedBytes = 0 }, Flows = [new() { Id = before[^1], DownloadRate = 90_000_000, DownloadedBytes = 90_000_000, UploadRate = 0, UploadedBytes = 0 }] },
        });
        Assert.Equal(before, model.Listing.Rows.Select(r => r.Id));
        // One that opens meanwhile stands behind them.
        sample.Tell(new Notice.FlowOpened { Generation = 52, Data = Row(model, before[0])!.Flow with { Id = 9000, StartedMs = Clock.Now } });
        model.Search = "";
        model.Paused = false;
        Assert.Equal([.. before, 9000], model.Listing.Rows.Select(r => r.Id));
        model.Sort(FlowColumn.DownRate, ascending: false);
        Assert.Equal(before[^1], model.Listing.Rows[0].Id);
    }

    /// <summary>Whatever the list is sorted by, it does not turn over while someone reads it, and what comes meanwhile stands at one of its ends.</summary>
    [Theory]
    [InlineData(FlowColumn.Bytes, false)]
    [InlineData(FlowColumn.Started, true)]
    public async Task AListThatIsReadKeepsItsOrder(FlowColumn order, bool first)
    {
        var (sample, model) = await Open();
        model.View = FlowScopeView.Active;
        model.Sort(order, ascending: false);
        var before = model.Listing.Rows.Select(r => r.Id).ToList();
        var flow = Row(model, before[0])!.Flow;
        void Second() => sample.Tell(new Notice.Traffic
        {
            Generation = 52,
            Data = new() { Point = new() { TimeMs = Clock.Now, IntervalMs = 1000, DownloadedBytes = 0, UploadedBytes = 0 }, Flows = [new() { Id = before[^1], DownloadRate = 90_000_000, DownloadedBytes = 90_000_000_000, UploadRate = 0, UploadedBytes = 0 }] },
        });
        model.Held = true;
        foreach (ulong id in new ulong[] { 9000, 9001 })
        {
            // The later one has moved more, and comes no nearer for it.
            sample.Tell(new Notice.FlowOpened { Generation = 52, Data = flow with { Id = id, StartedMs = Clock.Now, DownloadedBytes = id } });
            Second();
            Assert.Equal(first ? id : before[0], model.Listing.Rows[0].Id);
        }
        Assert.Equal(first ? [9001, 9000, .. before] : [.. before, 9000, 9001], model.Listing.Rows.Select(r => r.Id));
        model.Held = false;
        Second();
        if (order == FlowColumn.Bytes) Assert.Equal(before[^1], model.Listing.Rows[0].Id);
    }

    [Fact]
    public async Task TheListIsOfThisNetworkUnlessAskedForAll()
    {
        var (sample, model) = await Open();
        int here = model.Listing.Rows.Count;
        sample.Tell(new Notice.FlowOpened { Generation = 52, Data = model.Listing.Rows[0].Flow with { Id = 9000, StartedMs = Clock.Now, NetworkId = "n-office" } });
        sample.Tell(new Notice.FlowOpened { Generation = 52, Data = model.Listing.Rows[0].Flow with { Id = 9001, StartedMs = Clock.Now, NetworkId = null } });
        model.Search = " ";
        // One whose network nobody knows is not left out.
        Assert.Equal(here + 1, model.Listing.Rows.Count);
        model.Everywhere = true;
        Assert.Equal(here + 2, model.Listing.Rows.Count);
    }

    [Fact]
    public async Task AConnectionLivesAndEnds()
    {
        var (sample, model) = await Open();
        var flow = model.Listing.Rows.First(r => r.Active).Flow with { Id = 4000, DownloadedBytes = 0, DownloadRate = 0 };
        TrafficSample Second(params FlowTraffic[] flows) => new() { Flows = flows, Point = new() { TimeMs = Clock.Now, IntervalMs = 1000, DownloadedBytes = 0, UploadedBytes = 0 } };
        sample.Tell(new Notice.FlowOpened { Generation = 52, Data = flow });
        sample.Tell(new Notice.Traffic { Generation = 52, Data = Second(new FlowTraffic { Id = 4000, DownloadRate = 700, DownloadedBytes = 700, UploadRate = 0, UploadedBytes = 0 }) });
        Assert.Equal(700UL, Row(model, 4000)!.Flow.DownloadRate);
        // A second without it means it stood still.
        sample.Tell(new Notice.Traffic { Generation = 52, Data = Second() });
        Assert.Equal((0UL, 700UL), (Row(model, 4000)!.Flow.DownloadRate, Row(model, 4000)!.Flow.DownloadedBytes));
        model.Paused = true;
        sample.Tell(new Notice.FlowClosed
        {
            Generation = 52, Data = new() { Id = 4000, DownloadedBytes = 900, UploadedBytes = 5, Reason = FlowEndReason.Completed, Code = ReasonCode.FlowCompleted, Route = flow.Route },
        });
        Assert.True(Row(model, 4000)!.Active);
        model.Paused = false;
        Assert.Equal((FlowOutcome.Done, 900UL, "正常结束"), (Row(model, 4000)!.Outcome, Row(model, 4000)!.Flow.DownloadedBytes, Row(model, 4000)!.Ending));
    }

    /// <summary>The kernel tells of a refusal without its way, and then that the connection ended, which nothing went through.</summary>
    [Fact]
    public async Task WhatWasRefusedIsListedOnceAndByItsRecord()
    {
        var (sample, model) = await Open();
        var ways = model.Listing.Rows.Where(r => r.Active && r.Flow.Route.Outbound != "direct").ToList();
        model.Search = "quic.example";
        void Tell(ulong id, string outbound, bool ends)
        {
            var open = ways[0].Flow with { Id = id, StartedMs = Clock.Now - 1000, Network = Network.Udp, Domain = $"{id}.quic.example", Destination = $"{id}.quic.example:443", Route = new() { Outbound = outbound, Reason = "" } };
            var why = new FlowRefusal { Cause = RejectCause.Observation, Code = ReasonCode.RouteQuicUnreachable, Method = RejectMethod.Default, Reason = "QUIC is unreachable" };
            sample.Tell(new Notice.FlowOpened { Generation = 52, Data = open });
            sample.Kernel.Keep(open with { StartedMs = Clock.Now, EndedMs = Clock.Now, State = FlowState.Rejected, Route = ways[0].Flow.Route, Rejection = why });
            sample.Tell(new Notice.FlowRejected { Generation = 52, Data = new() { Id = id, Cause = why.Cause, Code = why.Code, Method = why.Method, Reason = why.Reason, Destination = open.Destination, Inbound = open.Inbound, Network = open.Network, Source = open.Source } });
            if (ends) sample.Tell(new Notice.FlowClosed { Generation = 52, Data = new() { Id = id, DownloadedBytes = 0, UploadedBytes = 0, Reason = FlowEndReason.Completed, Code = ReasonCode.FlowCompleted, Route = open.Route, OnlyRefused = outbound.Length == 0 ? true : null } });
        }
        Tell(4001, "", ends: true);
        // Another destination of this one was let through.
        Tell(4002, ways[0].Flow.Route.Outbound, ends: true);
        // The second of traffic, and then the records it had read.
        int changes = 0;
        model.Changed += () => Interlocked.Increment(ref changes);
        sample.Tell(new Notice.Traffic { Generation = 52, Data = new() { Flows = [], Point = new() { TimeMs = Clock.Now, IntervalMs = 1000, DownloadedBytes = 0, UploadedBytes = 0 } } });
        await Sample.Until(() => Volatile.Read(ref changes) == 2);
        Assert.Equal([(4001UL, FlowOutcome.FellBack), (4002UL, FlowOutcome.Done), (4002UL, FlowOutcome.FellBack)], model.Listing.Rows.Select(r => (r.Id, r.Outcome)).OrderBy(r => r));
        Assert.All(model.Listing.Rows, r => Assert.Equal(ways[0].Exit, r.Exit));
    }

    [Fact]
    public async Task AConnectionThatLacksItsProgramHasThatOfItsAppsOthers()
    {
        var (sample, model) = await Open();
        var known = model.Listing.Rows.First(r => r.Active && r.Flow.Origin?.Kind == FlowOriginKind.App);
        const string Path = @"C:\Apps\browser.exe";
        sample.Tell(new Notice.FlowOpened { Generation = 52, Data = known.Flow with { Id = 4000, Detail = new() { ProcessPath = Path } } });
        sample.Tell(new Notice.FlowOpened { Generation = 52, Data = known.Flow with { Id = 4001, Detail = null, Process = "browser.exe" } });
        model.Search = " ";
        Assert.Equal(Path, model.ProgramOf(Row(model, 4001)!));
    }

    /// <summary>The kernel tells of neither the opening nor the end of a connection that did not come about.</summary>
    [Fact]
    public async Task WhatDidNotConnectIsListedToo()
    {
        var (sample, model) = await Open();
        var failed = model.Listing.Rows.First(r => r.Outcome == FlowOutcome.Failed).Flow;
        int all = model.Listing.Count(FlowScopeView.Failed);
        void Second(ulong at) => sample.Tell(new Notice.Traffic { Generation = 52, Data = new() { Flows = [], Point = new() { TimeMs = at, IntervalMs = 1000, DownloadedBytes = 0, UploadedBytes = 0 } } });
        foreach (ulong id in new ulong[] { 4001, 4002 })
        {
            ulong at = Clock.Now + (id - 4000) * (ConnectionsModel.EndsMs + 1000);
            sample.Kernel.Keep(failed with { Id = id, Domain = $"no{id}.example", StartedMs = Clock.Now - 1, EndedMs = at });
            Second(at);
            await Sample.Until(() => Row(model, id) is not null);
        }
        Assert.Equal(all + 2, model.Listing.Count(FlowScopeView.Failed));
    }

    [Fact]
    public async Task MoreThanOneMessageHoldsIsReadToo()
    {
        var (sample, model) = await Open();
        int all = model.Listing.Count(FlowScopeView.All);
        var done = model.Listing.Rows.First(r => r.Outcome == FlowOutcome.Done).Flow;
        for (ulong id = 5000; id < 6500; id++) sample.Kernel.Keep(done with { Id = id, StartedMs = Clock.Now - 1, EndedMs = Clock.Now, Destination = new string('a', 800) + ".example:443" });
        model.Close();
        model.Open();
        await Sample.Until(() => Row(model, 5000) is not null);
        Assert.Equal(all + 1500, model.Listing.Count(FlowScopeView.All));
    }

    [Fact]
    public async Task ARestartedKernelNumbersItsConnectionsFromOneAgain()
    {
        var (sample, model) = await Open();
        var old = model.Listing.Rows.First(r => r.Outcome == FlowOutcome.Done);
        int all = model.Listing.Count(FlowScopeView.All);
        var flow = old.Flow with { StartedMs = Clock.Now, EndedMs = null, End = null, State = FlowState.Established, Domain = "new.example" };
        sample.Tell(new Notice.FlowOpened { Generation = 52, Data = flow });
        model.Search = " ";
        Assert.Equal(all + 1, model.Listing.Count(FlowScopeView.All));
        Assert.True(Row(model, old.Id)!.Active);
        sample.Tell(new Notice.FlowClosed
        {
            Generation = 52, Data = new() { Id = old.Id, DownloadedBytes = 900, UploadedBytes = 5, Reason = FlowEndReason.Completed, Code = ReasonCode.FlowCompleted, Route = flow.Route },
        });
        model.Search = "";
        Assert.Equal(900UL, Row(model, old.Id)!.Flow.DownloadedBytes);
        Assert.Equal(old, model.Find(old.Key));
    }

    [Theory]
    [InlineData("unknown", "未知进程")]
    [InlineData("svchost.exe", "svchost.exe")]
    public void AProcessNobodyCouldNameSaysSo(string key, string name) => Assert.Equal(name, Flows.Origin(FlowOriginKind.System, key, null));

    [Fact]
    public async Task EndingAConnectionMovesItToTheFinished()
    {
        var (_, model) = await Open();
        int running = model.Listing.Count(FlowScopeView.Active);
        var row = model.Listing.Rows.First(r => r.Active);
        await Sample.Next(a => model.Changed += a, () => _ = model.End([row]));
        Assert.Equal("被手动关闭", Row(model, row.Id)!.Ending);
        Assert.Equal(running - 1, model.Listing.Count(FlowScopeView.Active));
    }

    [Fact]
    public async Task TheBusySampleGoesOnOpeningAndEndingConnections()
    {
        var sample = await Sample.Open(SampleKernel.Busy);
        var model = new ConnectionsModel(sample.Store);
        model.Open();
        await Sample.Until(() => model.Loaded);
        var minute = sample.Kernel.Minute;
        for (int second = 0; second < 30; second++) sample.Kernel.Second(second, minute);
        var told = new List<Notice>();
        await foreach (var signal in sample.Kernel.Signals)
        {
            if (signal is KernelSignal.Update { Value: Update.Event { EventValue: var notice } }) told.Add(notice);
            // Two open each second, and two end once two dozen are open.
            if (told.Count(n => n is Notice.FlowOpened or Notice.FlowClosed) == 60 + 36) break;
        }
        foreach (var notice in told) sample.Tell(notice);
        model.Minutes = 1;
        Assert.Equal(24, model.Listing.Rows.Count(r => r.Id >= 1_000_000 && r.Active));
        Assert.Equal(36, model.Listing.Rows.Count(r => r.Id >= 1_000_000 && !r.Active));
    }
}
