using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

/// <summary>What the problems are called and told of.</summary>
[Collection("clock")]
public class ProblemTests
{
    /// <summary>2026-12-24 10:00 in the sample's zone.</summary>
    public const ulong Now = 1_798_077_600_000, Minute = Traffic.MinuteMs, Day = 24 * 60 * Minute;

    public static ConclusionObject Of(ConclusionObjectKind kind, string name) => new() { Kind = kind, Name = name };

    public static InsightProblem Problem(InsightProblemKind kind = InsightProblemKind.Slow, ConclusionObject? of = null, ulong id = 1, ulong started = Now - 38 * Minute, ulong? ended = null, ulong? last = null) => new()
    {
        Id = id, Kind = kind, Level = ConclusionLevel.TellsWhy, Object = of ?? Of(ConclusionObjectKind.Node, "tokyo"), NetworkId = "n", StartedMs = started, EndedMs = ended, LastMs = last ?? ended ?? Now,
        DownloadedBytes = 0, UploadedBytes = 0, SitesTotal = 0,
    };

    private static ProblemWords Words(InsightProblem p)
    {
        Clock.Set(Now, SampleKernel.Zone);
        return new(p, id => id == "n" ? "家里" : null, Nodes.Label);
    }

    private static InsightProblemMeasure Measure(string name, double ms, bool slow = false) => new() { Enough = true, Leg = InsightLeg.Node, Outbound = name, NowMs = ms, Samples = 9, Slow = slow ? true : null };
    private static InsightProblemSite Site(string key, string? name = null) => new() { Condition = InsightCondition.Slow, Failed = 0, Flows = 3, Response = new() { Enough = true, Samples = 3 }, Site = new() { Key = key, Name = name } };

    [Fact]
    public void ATitleSaysWhatHappenedToWhat()
    {
        Assert.Equal(("tokyo 变慢", "变慢"), (Words(Problem()).Title, Words(Problem()).State));
        Assert.Equal("GitHub 打不开", Words(Problem(InsightProblemKind.Failing, Of(ConclusionObjectKind.Site, "github.com")) with { Site = new() { Key = "github.com", Name = "GitHub" } }).Title);
        Assert.Equal("tokyo 连不上", Words(Problem(InsightProblemKind.Failing)).Title);
        Assert.Equal("家里 IPv6 不通", Words(Problem(InsightProblemKind.Ipv6Unreachable, Of(ConclusionObjectKind.Network, "n"))).Title);
    }

    [Fact]
    public void StateUsesTheNamedVariantOrFallsBackToTheObject()
    {
        var site = Problem(InsightProblemKind.Failing, Of(ConclusionObjectKind.Site, "github.com"));
        Assert.Equal("失败变多", Words(site with { Text = "problem.failing/failing_more" }).State);
        Assert.Equal("打不开", Words(site with { Text = "problem.failing/new" }).State);
        Assert.Equal("打不开", Words(site).State);
    }

    /// <summary>A kernel newer than the app can tell of a kind, or of a range of legs, that it has no words for: it claims no more than it knows.</summary>
    [Fact]
    public void WhatHasNoWordsIsNotGuessed()
    {
        var unheard = Words(Problem(InsightProblemKind.Unknown));
        Assert.Equal(("tokyo", null, "tokyo"), (unheard.Title, unheard.State, unheard.Headline));
        Assert.Equal("tokyo 变慢", Words(Problem() with { SlowIn = InsightLeg.Unknown }).Headline);
        Assert.Equal("tokyo 变慢", Words(Problem()).Headline);
        Assert.Equal("慢在路由器", Words(Problem() with { SlowIn = InsightLeg.Router }).Headline);
        Assert.Equal("慢在 tokyo", Words(Problem() with { SlowIn = InsightLeg.Node }).Headline);
        // Of a network, the node is named only when one alone was slow.
        var home = Problem(of: Of(ConclusionObjectKind.Network, "n")) with { SlowIn = InsightLeg.Node, Measures = [Measure("a", 300, slow: true), Measure("b", 300)] };
        Assert.Equal("慢在 a", Words(home).Headline);
        Assert.Equal("慢在 节点", Words(home with { Measures = [Measure("a", 300, slow: true), Measure("b", 300, slow: true)] }).Headline);
    }

    [Fact]
    public void EveryKnownKindAndLegHasWords()
    {
        foreach (var kind in Enum.GetValues<InsightProblemKind>().Where(k => k != InsightProblemKind.Unknown)) Assert.NotNull(Words(Problem(kind)).State);
        foreach (var leg in Enum.GetValues<InsightLeg>().Where(l => l != InsightLeg.Unknown)) Assert.True(TextTable.Leg.ContainsKey(leg.Name()) && TextTable.Leg.ContainsKey(leg.Name() + "/slow"));
        Assert.Equal(["变慢", "打不开", "连不上"], [ProblemWords.Said(InsightCondition.Slow, FlowAxis.Exit), ProblemWords.Said(InsightCondition.Failing, FlowAxis.Site),
            ProblemWords.Said(InsightCondition.Failing, FlowAxis.Exit)]);
    }

    /// <summary>The sites stand beside it already, by the names people know.</summary>
    [Fact]
    public void WhatHadTheSameCauseIsSaidOnce()
    {
        InsightProblemPart Part(string name) => new() { Kind = InsightProblemKind.Slow, Object = Of(ConclusionObjectKind.Site, name), StartedMs = Now };
        var problem = Problem() with { Measures = [Measure("tokyo", 310, slow: true)], Sites = [Site("github.com", "GitHub")], Parts = [Part("github.com"), Part("openai.com")] };
        Assert.Equal("openai.com", Words(problem).Facts.Single(f => f.Label == "同一个原因").Value);
        Assert.Equal("OpenAI", Words(problem with { Parts = [Part("openai.com") with { SiteName = "OpenAI" }] }).Facts.Single(f => f.Label == "同一个原因").Value);
        Assert.DoesNotContain(Words(problem with { Parts = [Part("github.com")] }).Facts, f => f.Label == "同一个原因");
    }

    [Fact]
    public void OnlyTheSitesItAffectedAreCounted()
    {
        Assert.Equal("2 个", Words(Problem() with { SitesTotal = 5, SitesAffected = 2 }).Facts.Single(f => f.Label == "影响的网站").Value);
        Assert.DoesNotContain(Words(Problem() with { SitesTotal = 5 }).Facts, f => f.Label == "影响的网站");
    }

    /// <summary>One that another took the place of names that one, or says nothing of its end.</summary>
    [Fact]
    public void WhyItEnded()
    {
        string? End(InsightProblem p) => Words(p).Facts.FirstOrDefault(f => f.Label == "结束")?.Value;
        var over = Problem(ended: Now) with { End = ConclusionEnd.Superseded };
        Assert.Null(End(over));
        Assert.Equal("被「家里 变慢」取代", End(over with { SupersededBy = new() { Kind = InsightProblemKind.Slow, Object = Of(ConclusionObjectKind.Network, "n"), StartedMs = Now } }));
        Assert.Equal("被「GitHub 打不开」取代", End(over with { SupersededBy = new() { Kind = InsightProblemKind.Failing, Object = Of(ConclusionObjectKind.Site, "github.com"), SiteName = "GitHub", StartedMs = Now } }));
        Assert.Equal("已恢复", End(over with { End = ConclusionEnd.Recovered }));
        Assert.Null(End(Problem()));
    }

    [Fact]
    public void WhenItWas()
    {
        const ulong start = Now - 38 * Minute, yesterday = start - Day;
        Assert.Equal("09:22 起", Words(Problem()).When(Now));
        Assert.Equal("09:22 · 23 分钟", Words(Problem(ended: start + 23 * Minute)).When(Now));
        Assert.Equal("昨天 09:22 起", Words(Problem(started: yesterday)).When(Now));
        Assert.Equal("昨天 09:22 · 不到 1 分钟", Words(Problem(started: yesterday, ended: yesterday + 5000)).Full(Now));
        Assert.Equal("昨天 09:22", Words(Problem(started: yesterday, ended: yesterday + 5000)).Start(Now));
        Assert.Equal(["59 分钟", "1 小时", "1 小时 1 分", "10 小时", "1 天", "1 天 4 小时"], new ulong[] { 59, 60, 61, 600, 1440, 1680 }.Select(m => ProblemWords.Length(m * Minute)));
    }

    [Fact]
    public void TheListPutsWhatHoldsNowFirstThenByDay()
    {
        Clock.Set(Now, SampleKernel.Zone);
        const ulong start = Now - 38 * Minute;
        var days = Problems.ByDay([Problem(id: 1, started: start - 3 * Day), Problem(id: 2, started: start, ended: start + 1), Problem(id: 3, started: start - 2 * Day, ended: start - Day), Problem(id: 4, started: start - 1, ended: start)], Now);
        Assert.Equal(["现在", "今天", "12月22日"], days.Select(d => d.Title));
        Assert.Equal([[1], [2, 4], [3]], days.Select(d => d.Problems.Select(p => p.Id)));
    }

    /// <summary>Red is for what does not work, orange for what the user can feel, and neither for what Rivulet already dealt with.</summary>
    [Fact]
    public void TheToneFollowsWhatTheUserFeels()
    {
        Assert.Equal(ProblemTone.Failing, Problem(InsightProblemKind.Failing).Tone);
        Assert.Equal(ProblemTone.Slow, (Problem() with { Level = ConclusionLevel.Handled }).Tone);
        Assert.Equal(ProblemTone.Slow, (Problem(InsightProblemKind.CaptivePortal) with { Level = ConclusionLevel.NeedsYou }).Tone);
        Assert.Equal(ProblemTone.Note, (Problem(InsightProblemKind.Ipv6Unreachable) with { Level = ConclusionLevel.Handled }).Tone);
    }

    // On the chart

    private static List<InsightBar> Bars(int count) => [.. Enumerable.Range(0, count).Select(i => new InsightBar { StartMs = (ulong)i * 100, DurationMs = 100, DownloadedBytes = 1, UploadedBytes = 1 })];

    [Fact]
    public void AProblemCoversTheBarsItFellInto()
    {
        // The last may be over, though that is not certain yet: as long as it was seen.
        var marks = DayMarks.Of([Problem(id: 1, started: 250, ended: 420), Problem(id: 2, started: 910), Problem(id: 3, started: 310, ended: 310), Problem(id: 4, started: 2000), Problem(id: 5, started: 250, last: 640)], Bars(10), 1000);
        Assert.Equal([(1UL, 2, 4, false), (2UL, 9, 9, true), (3UL, 3, 3, false), (5UL, 2, 6, true)], marks.Select(m => (m.Id, m.From, m.To, m.Running)));
    }

    [Fact]
    public void NamesHideNeitherBarsNorOneAnother()
    {
        double[] tops = [90, 90, 40, 90, 90, 90, 90, 90, 90, 90];
        var marks = new[] { 2, 3, 9 }.Select((bar, i) => new DayMarks.Mark((ulong)i, bar, bar, false, (ulong)bar)).ToList();
        var widths = new Dictionary<ulong, double> { [0] = 60, [1] = 60, [2] = 60 };
        var placed = DayMarks.Names(marks, widths, tops, 20, 200);
        Assert.Equal(3, placed.Count);
        foreach (var (id, p) in placed)
        {
            Assert.True(p.X >= 0 && p.X + p.Width <= 200 && p.Y >= 0);
            for (int bar = 0; bar < tops.Length; bar++) if (p.X < (bar + 1) * 20 && p.X + p.Width > bar * 20) Assert.True(p.Y + p.Height <= tops[bar]);
            Assert.All(placed, other => Assert.True(other.Key == id || !p.Meets(other.Value)));
        }
        // No room above a full bar: left out, not drawn over it.
        Assert.Empty(DayMarks.Names(marks[..1], widths, [.. tops.Select(_ => 10.0)], 20, 200));
    }

    [Fact]
    public void TheTimesStandOnWholeHoursAcrossAShorterDay()
    {
        Clock.Set(Now, TimeZoneInfo.FindSystemTimeZoneById("Europe/Berlin"));
        try
        {
            // The clock skips 02:00 on 2026-03-29.
            ulong start = Format.Unix(new(2026, 3, 28, 20, 0, 0));
            Assert.Equal(["00:00", "06:00", "12:00", "18:00"], DayMarks.Ticks(start, start + Day, days: false, 6).Select(t => t.Label));
            Assert.Equal(["3月29日", "3月30日", "3月31日"], DayMarks.Ticks(start, start + 3 * Day, days: true, 1).Select(t => t.Label));
        }
        finally
        {
            Clock.Set(Now, SampleKernel.Zone);
        }
    }

    // The model

    private static async Task<(DiscoveryModel Model, ulong Now)> Read(Func<ulong, IReadOnlyList<InsightProblem>> problems)
    {
        var sample = await Sample.Open();
        ulong now = Clock.Now;
        sample.Kernel.Told = problems(now);
        var model = new DiscoveryModel(sample.Store);
        await model.Refresh();
        return (model, now);
    }

    /// <summary>One too brief to be told of marks nothing and is in no list, until it is opened from its site's page.</summary>
    [Fact]
    public async Task WhatIsOnlyRecordedMarksNothingAndStaysOutOfTheList()
    {
        var (model, _) = await Read(now =>
        [
            Problem(id: 1, started: now - 9), Problem(of: Of(ConclusionObjectKind.Site, "openai.com"), id: 2, started: now - 9) with { Level = ConclusionLevel.RecordOnly, Sites = [Site("openai.com")] },
            Problem(InsightProblemKind.Ipv6Unreachable, Of(ConclusionObjectKind.Network, "n"), id: 3, started: now - 9) with { Level = ConclusionLevel.Handled },
        ]);
        Assert.Equal([1UL, 3UL], model.Listed.Select(p => p.Id));
        Assert.Equal(1, model.Pressing);
        Assert.Equal((InsightCondition.Slow, InsightCondition.Slow), (model.Conditions[LinkKey.Site("openai.com")], model.Conditions[LinkKey.Exit("tokyo")]));
        Assert.Equal((null, InsightCondition.Slow), (model.Troubles.At(LinkKey.Site("openai.com")), model.Troubles.At(LinkKey.Exit("tokyo"))?.Condition));
        model.Select(2);
        Assert.Equal([1UL, 2UL, 3UL], model.Listed.Select(p => p.Id));
    }

    [Fact]
    public async Task AFailureIsNotHiddenByASlowerOneAndAnEndedOneMarksNothing()
    {
        var node = Of(ConclusionObjectKind.Node, "a");
        var (model, _) = await Read(now =>
        [
            Problem(InsightProblemKind.Failing, node, 1, now - 9), Problem(InsightProblemKind.Slow, node, 2, now - 9) with { Measures = [Measure("a", 310, slow: true), Measure("b", 45), Measure("c", 900, slow: true)] },
            Problem(InsightProblemKind.Failing, Of(ConclusionObjectKind.Node, "b"), 3, now - 9, now - 1), Problem(InsightProblemKind.Slow, node, 4, now - 9, now - 1) with { Measures = [Measure("b", 9)] },
        ]);
        Assert.Equal([KeyValuePair.Create(LinkKey.Exit("a"), InsightCondition.Failing)], model.Conditions);
        // Every place that offers another node for one in trouble goes by the same numbers.
        Assert.Equal([KeyValuePair.Create("b", 45.0)], model.Measured("a"));
        Assert.Empty(model.Measured("b"));
    }

    /// <summary>An older problem brings the view that has it, and leaving it brings back the user's.</summary>
    [Fact]
    public async Task AProblemMovesTheSpanOnlyWhileItIsChosen()
    {
        var (model, _) = await Read(now => [Problem(id: 1, started: now - 9), Problem(id: 2, started: now - 3 * Day, ended: now - 3 * Day + 9), Problem(id: 3, started: now - 16 * Day, ended: now - 16 * Day + 9)]);
        foreach (var (id, span) in new[] { (1UL, DiscoverySpan.Day), (2UL, DiscoverySpan.Days), (3UL, DiscoverySpan.Days) })
        {
            model.Select(id);
            Assert.Equal(span, model.Span);
        }
        model.Select(null);
        Assert.Equal(DiscoverySpan.Day, model.Span);
        model.Select(2);
        model.Choose(DiscoverySpan.Days);
        model.Select(null);
        Assert.Equal(DiscoverySpan.Days, model.Span);
    }

    [Fact]
    public async Task TheBarsOfAnOldProblemEndSomeDaysAfterIt()
    {
        var sample = await Sample.Open();
        var model = new DiscoveryModel(sample.Store) { Showing = true };
        model.Showing = true;
        await model.Refresh();
        await Sample.Until(() => model is { Loaded: true, Overview: not null });
        var old = model.Listed.MinBy(p => p.StartedMs)!;
        await Sample.Until(() => model.Overview is not null);
        model.Select(old.Id);
        await Sample.Until(() => model.Overview!.UntilMs == old.LastMs + 4 * Day && model.Detail is not null);
        Assert.Contains(DayMarks.Of(model.Listed, model.Overview!.Bars, model.Overview.UntilMs), m => m.Id == old.Id);
        Assert.Equal(0UL, model.Kept);
    }
}

/// <summary>What is known of one site, node or app, and what would make it go better.</summary>
[Collection("clock")]
public class SubjectTests
{
    private static InsightSiteOutbound Way(string name, double? ms, InsightCondition condition = InsightCondition.Fine, bool current = false, bool? udp = null, bool enough = true) => new()
    {
        Outbound = name, Condition = condition, Current = current ? true : null, Udp = udp, Response = new() { Enough = enough, NowMs = ms, Samples = 9 }, Flows = 9, Failed = 0, DownloadedBytes = 0, UploadedBytes = 0,
    };

    private static InsightSiteDetail Detail(InsightCondition condition, params InsightSiteOutbound[] ways) => new()
    {
        AtMs = 400_000, SinceMs = 0, UntilMs = 0, Domains = [], TestUrl = "", Outbounds = ways, SlowIn = InsightLeg.Node,
        Usage = new() { Site = new() { Key = "github.com" }, Condition = condition, Outbound = "a", Problem = 1, Response = new() { Enough = true, NowMs = 500, Samples = 9 }, Flows = 9, Failed = 0, DownloadedBytes = 0, UploadedBytes = 0 },
    };

    [Fact]
    public async Task AnotherOutboundIsOfferedOnlyWhenItWouldHelp()
    {
        var model = new SubjectModel((await Sample.Open()).Store);
        string? Better(InsightCondition condition, bool udp, params InsightSiteOutbound[] ways) => model.Better(Detail(condition, ways), udp)?.Outbound;
        var slow = Way("a", 500, InsightCondition.Slow, current: true);
        Assert.Equal("c", Better(InsightCondition.Slow, false, slow, Way("b", 200), Way("c", 150)));
        Assert.Null(Better(InsightCondition.Fine, false, slow, Way("b", 200)));
        // Not clearly quicker, not known well enough, in trouble itself, or no node.
        Assert.Null(Better(InsightCondition.Slow, false, slow, Way("b", 450)));
        Assert.Null(Better(InsightCondition.Slow, false, slow, Way("b", 100, enough: false)));
        Assert.Null(Better(InsightCondition.Slow, false, slow, Way("b", 100, InsightCondition.Slow)));
        Assert.Null(Better(InsightCondition.Slow, false, slow, Way("direct", 20)));
        // What carries no UDP does not help a site that uses it.
        Assert.Equal("c", Better(InsightCondition.Slow, true, slow, Way("b", 100, udp: false), Way("c", 200, udp: true)));
        // Where nothing gets through, slower is still better.
        Assert.Equal("b", Better(InsightCondition.Failing, false, Way("a", null, InsightCondition.Failing, current: true), Way("b", 900)));
    }

    /// <summary>The page shows how the other nodes did meanwhile: the one offered is the best of those.</summary>
    [Fact]
    public async Task ANodeInTroubleIsLeftForTheBestOfTheOthers()
    {
        var store = (await Sample.Open()).Store;
        var model = new SubjectModel(store);
        var slow = new Dictionary<LinkKey, InsightCondition> { [LinkKey.Exit("tokyo-naive")] = InsightCondition.Slow, [LinkKey.Exit("sg-naive")] = InsightCondition.Slow };
        Dictionary<string, double> measured = new() { ["hk-naive"] = 45, ["tokyo-snell6"] = 70, ["sg-naive"] = 9 }, none = [];
        Assert.Equal("hk-naive", model.Better("tokyo-naive", "proxy", slow, measured, 0));
        Assert.Null(model.Better("tokyo-naive", "proxy", new Dictionary<LinkKey, InsightCondition>(), measured, 0));
        // Without a measurement a test tells, but not one from before the trouble.
        Assert.Equal("tokyo-snell6", model.Better("tokyo-naive", "proxy", slow, none, 0));
        Assert.Null(model.Better("tokyo-naive", "proxy", slow, none, store.Latency("tokyo-snell6")!.TestedAtMs + 1));
        Assert.Equal(["tokyo-naive", "hk-naive", "sg-naive", "tokyo-snell6", "us-naive"], model.Candidates("tokyo-naive"));
    }

    [Fact]
    public async Task AChoiceMadeHereCanBeTakenBack()
    {
        var store = (await Sample.Open()).Store;
        var model = new SubjectModel(store);
        await model.Switch("proxy", "tokyo-naive", "hk-naive");
        Assert.Equal(("hk-naive", "proxy"), (store.Selected("proxy"), Assert.Single(model.Standing).Group));
        await model.Switch("proxy", "hk-naive", "tokyo-naive");
        Assert.Equal("tokyo-naive", store.Selected("proxy"));
        Assert.Empty(model.Standing);
    }

    private static FlowRow Row(ulong id, string outbound = "a", ulong started = 1000, FlowOutcome outcome = FlowOutcome.Active, Network network = Network.Tcp, string site = "github.com", ulong received = 0, TimingStage stage = TimingStage.Connect) => FlowRow.Of(new Flow
    {
        Id = id, StartedMs = started, EndedMs = outcome == FlowOutcome.Active ? null : started + 9, State = outcome == FlowOutcome.Active ? FlowState.Established : FlowState.Closed, Network = network, Generation = 1, Inbound = "tun-in", Source = "s",
        Destination = site + ":443", Domain = site, DownloadedBytes = received, UploadedBytes = 0, Origin = new() { Key = "app.exe", Kind = FlowOriginKind.App }, Route = new() { Outbound = outbound, Reason = "final" },
        Target = new() { Key = site, Kind = FlowTargetKind.Domain }, Timing = outcome == FlowOutcome.Failed ? new() { FailedStage = stage } : null,
        End = outcome switch { FlowOutcome.Failed => new() { Reason = FlowEndReason.Error, Code = ReasonCode.OutboundTimeout }, FlowOutcome.Done => new() { Reason = FlowEndReason.Completed }, _ => null },
    });

    [Fact]
    public void ASiteGoesWhereItsConnectionsWentSince()
    {
        var detail = Detail(InsightCondition.Slow, Way("a", 500, InsightCondition.Slow, current: true), Way("b", 90));
        SubjectLive Live(params FlowRow[] rows) => SubjectLive.Of(rows, LinkKey.Site("github.com"), _ => false);
        InsightSiteDetail Going(params FlowRow[] rows) => Live(rows).Going(detail);
        var moved = Going(Row(1, "a", 401_000), Row(2, "b", 402_000));
        Assert.Equal([("b", true), ("a", false)], moved.Outbounds.Select(o => (o.Outbound, o.Current == true)));
        Assert.Equal((90.0, InsightCondition.Fine, null, null), (moved.Usage.Response.NowMs, moved.Usage.Condition, moved.Usage.Problem, moved.SlowIn));
        // One not heard of yet, what the report already has, and what it knew of.
        Assert.Equal(["c", "a", "b"], Going(Row(1, "c", 402_000)).Outbounds.Select(o => o.Outbound));
        Assert.Same(detail, Going(Row(1, "a", 402_000)));
        Assert.Same(detail, Going(Row(1, "b", 395_000)));
        // The odd datagram through another node is not where the site goes.
        Assert.Same(detail, Going(Row(1, "a", 401_000), Row(2, "a", 401_000), Row(3, "b", 409_000, network: Network.Udp)));
        // What stands under its name says the same, without the rule it went by before.
        var old = Live(Row(1, "a", 90_000));
        Assert.Equal(("a", old.Latest!.Rule), old.Stands(detail));
        // The kernel answered after that: its word counts, whatever the old connection says.
        detail = detail with { AtMs = 410_000, Outbounds = [Way("c", 90, current: true), Way("a", 500)], Usage = detail.Usage with { Outbound = "c" } };
        Assert.Same(detail, Going(Row(1, "a", 404_000)));
        Assert.Equal(("c", null), old.Stands(Going(Row(1, "a", 404_000))));
    }

    /// <summary>Whoever sends it another way, and however.</summary>
    [Fact]
    public async Task WhatCanSendASiteAnotherWayHasTheKernelAskedAgain()
    {
        var sample = await Sample.Open();
        var store = sample.Store;
        var model = new SubjectModel(store);
        int Asked() => sample.Asked.OfType<InsightSiteQuery>().Count();
        model.Show(LinkKey.Site("github.com"), null);
        store.Changed += () => model.Show(LinkKey.Site("github.com"), null);
        await Sample.Until(() => Asked() == 1);
        ulong generation = store.Info!.Generation;
        Notice[] turns =
        [
            new Notice.SelectorChanged { Generation = generation, Data = new() { Group = "proxy", Member = "hk-naive" } },
            new Notice.GroupSwitched { Generation = generation, Data = new() { Group = "auto", Member = "hk-naive", Previous = "tokyo-naive", Network = Network.Tcp, Reason = GroupSwitchReason.Probe } },
            new Notice.RuleSetUpdated { Generation = generation, Data = "ads" },
            new Notice.NetworkChanged { Generation = generation, Data = new() { Change = NetworkChangeKind.Started, Network = store.Info.Network } },
        ];
        for (int i = 0; i < turns.Length; i++)
        {
            sample.Tell(turns[i]);
            await Sample.Until(() => Asked() == 2 + i);
        }
    }

    [Fact]
    public void WhatTheListSaysOfOneSiteCountsNothingElse()
    {
        FlowRow[] rows = [Row(1), Row(2, site: "other.com"), Row(3, outcome: FlowOutcome.Failed), Row(4, outcome: FlowOutcome.Done)];
        var live = SubjectLive.Of(rows, LinkKey.Site("github.com"), _ => false);
        Assert.Equal(3, live.Total);
        var app = SubjectLive.Of(rows, App, _ => false);
        Assert.Equal((4, 1), (app.Total, app.Sites["github.com"].Hosts));
    }

    private static readonly LinkKey App = new(FlowAxis.Source, "app.exe", FlowOriginKind.App);

    /// <summary>Connections to hosts: when they began, what came of it, and where they failed.</summary>
    private static HostReach Reach(bool direct, params (string Host, ulong At, ulong Received, TimingStage? Stage)[] made) =>
        HostReach.Of(made.Select((m, i) => Row((ulong)i, started: m.At, outcome: m.Stage is null ? FlowOutcome.Done : FlowOutcome.Failed, site: m.Host, received: m.Received, stage: m.Stage ?? default)), _ => direct);

    /// <summary>The page opens; its statistics host is reset thirteen times before a byte came.</summary>
    [Fact]
    public void ASiteThatOpensDoesNotFailForAHostOfItsThatDoesNot()
    {
        var site = LinkKey.Site("github.com");
        var tries = Enumerable.Range(1, 13).Select(i => ("collector.github.com", (ulong)i, 0UL, (TimingStage?)TimingStage.Confirm)).ToArray();
        var github = Reach(false, [("github.com", 5, 9000, null), .. tries]);
        Assert.Equal([new("collector.github.com", 13, "到网站", false)], github.InTrouble);
        Assert.Equal((false, false), (github.Fails(site), github.Fails(App)));
        Assert.Equal(new(1, "1 个域名没连上", false), github.Said(site));
        // Nothing else opened: then it is all there is to the site.
        Assert.True(Reach(false, tries).Fails(site));
        // What a person opens does not, though another host does.
        var home = Reach(false, ("api.github.com", 1, 900, null), ("www.github.com", 2, 0, TimingStage.Confirm));
        Assert.Equal((true, false), (home.Fails(site), home.Fails(App)));
    }

    [Fact]
    public void AHostIsInTroubleUntilItWorksAgain()
    {
        const TimingStage Connect = TimingStage.Connect;
        // Once is nothing for one that works.
        Assert.Empty(Reach(false, ("a.com", 1, 9, null), ("a.com", 2, 0, Connect)).InTrouble);
        Assert.Equal(2, Assert.Single(Reach(false, ("a.com", 1, 9, null), ("a.com", 2, 0, Connect), ("a.com", 3, 0, Connect)).InTrouble).Attempts);
        // Whatever order they come in.
        Assert.Empty(Reach(false, ("a.com", 3, 9, null), ("a.com", 1, 0, Connect), ("a.com", 2, 0, Connect)).InTrouble);
        Assert.Null(Reach(false, ("a.com", 1, 0, Connect), ("a.com", 2, 0, Connect), ("a.com", 3, 9, null)).Said(App));
        // Those of no known app are of several.
        var lost = Reach(false, ("a.com", 1, 0, Connect), ("b.com", 2, 0, Connect));
        Assert.True(lost.Fails(App) && !lost.Fails(LinkKey.UnknownProcess));
        // It breaks off after something came each time.
        var broken = Reach(false, ("a.com", 1, 9, TimingStage.Transfer));
        Assert.Equal([new("a.com", 1, "传输", true)], broken.InTrouble);
        Assert.Equal("1 个域名传输中断", broken.Said(App)!.Words);
        Assert.Equal(("到网站", "到节点"), (Reach(true, ("a.com", 1, 0, Connect)).InTrouble[0].Stage, Reach(false, ("a.com", 1, 0, Connect)).InTrouble[0].Stage));
    }

    /// <summary>One host may be the host's own doing; several with nothing beside them are the node's.</summary>
    [Fact]
    public void AnOutboundFailsWhenNothingGetsThroughIt()
    {
        const TimingStage Confirm = TimingStage.Confirm;
        var exit = LinkKey.Exit("tokyo-naive");
        Assert.False(Reach(false, ("a.com", 1, 0, Confirm)).Fails(exit));
        Assert.True(Reach(false, ("a.com", 1, 0, Confirm), ("b.com", 2, 0, Confirm)).Fails(exit));
        Assert.False(Reach(false, ("a.com", 1, 0, Confirm), ("b.com", 2, 0, Confirm), ("c.com", 2, 9, null)).Fails(exit));
    }

    /// <summary>
    /// While a name has any that failed, it is marked exactly when one of them is red; nothing is
    /// red with nothing listed.
    /// </summary>
    [Fact]
    public void ANameIsMarkedExactlyWhenOneOfItsFailuresIsRed()
    {
        FlowRow Failed(ulong id, string site, string exit, string network = "home") => FlowRow.Of(Row(id, exit, outcome: FlowOutcome.Failed, site: site).Flow with
        {
            NetworkId = network, Origin = new() { Key = $"app of {site}", Kind = FlowOriginKind.App },
        });
        FlowRow[] rows = [Failed(1, "github.com", "tokyo"), Failed(2, "qq.com", "osaka"), Failed(3, "discord.com", "osaka"), Row(4, "osaka", site: "discord.com"), Failed(5, "a.example", "osaka", "n")];
        InsightProblem[] listed =
        [
            ProblemTests.Problem(), ProblemTests.Problem(InsightProblemKind.Failing), ProblemTests.Problem(InsightProblemKind.Failing, ProblemTests.Of(ConclusionObjectKind.Site, "discord.com")), ProblemTests.Problem(of: ProblemTests.Of(ConclusionObjectKind.Network, "n")),
            ProblemTests.Problem(InsightProblemKind.Failing, ended: ProblemTests.Now),
        ];
        InsightProblem[][] cases = [[], listed, .. listed.Select(p => new[] { p })];
        foreach (var problems in cases)
        {
            var troubles = new Troubles(problems);
            var red = rows.Where(r => troubles.Of(r) is not null).ToList();
            Assert.Equal(problems.Any(p => p.IsRunning), red.Count > 0);
            foreach (var axis in new[] { FlowAxis.Source, FlowAxis.Site, FlowAxis.Exit })
                foreach (var group in rows.Where(r => r.Outcome == FlowOutcome.Failed).GroupBy(r => r.Of(axis).Key))
                {
                    Assert.Equal((group.Key, group.Any(red.Contains)), (group.Key, troubles.Of(group.Key, group) is not null));
                    Assert.Equal(troubles.Of(group.Key, group), SubjectLive.Of(rows, group.Key, _ => false, troubles).Trouble);
                }
        }
    }

    /// <summary>The app went on over TCP: nobody was refused anything, and none of the kernel's English shows.</summary>
    [Fact]
    public void QuicGivenUpForTcpIsNoRefusal()
    {
        FlowRow Refused(ReasonCode code, string outbound) => FlowRow.Of(Row(1, outbound, network: Network.Udp).Flow with
        {
            State = FlowState.Rejected, EndedMs = 1000, Rejection = new() { Cause = RejectCause.Observation, Code = code, Method = RejectMethod.Default, Reason = "QUIC is unreachable through 'jp' (observation 2)" },
        });
        var row = Refused(ReasonCode.RouteQuicUnreachable, "jp");
        Assert.Equal((FlowOutcome.FellBack, "jp", "这条路径的 QUIC 不通，让应用改走 TCP", "—"), (row.Outcome, row.Names.Exit.Key.Name, row.Ending, row.Rule));
        var live = SubjectLive.Of([row], LinkKey.Site("github.com"), _ => false);
        Assert.Equal((1, false, null, null), (live.Total, live.UsesUdp, live.Latest, live.Troubled));
        // Another refusal stays one, in words as well.
        var none = Refused(ReasonCode.RouteNoRoute, "");
        Assert.Equal((FlowOutcome.Refused, LinkKey.Refused, "没有路由", "—"), (none.Outcome, none.Names.Exit.Key, none.Ending, none.Rule));
    }

    /// <summary>A connection that was slow says in which part, and lists the lookup apart from the rules.</summary>
    [Fact]
    public void ASlowConnectionSaysWhereItsTimeWent()
    {
        var row = Row(1, outcome: FlowOutcome.Done);
        FlowRow Slow(InsightLeg leg) => FlowRow.Of(row.Flow with { Timing = new() { ConnectMs = 294, FirstDownloadMs = 2492, NodeRttMs = 2, RouteDnsMs = 2020, RoutingMs = 2024, SlowIn = leg, Wait = new() { DnsMs = 2020, NodeMs = 296, ProcessingMs = 172, RoutingMs = 4 } } });
        Assert.Null(Flows.Slow(row));
        Assert.Equal("慢在解析域名", Flows.Slow(Slow(InsightLeg.Dns)));
        Assert.Equal($"慢在 {row.Exit}", Flows.Slow(Slow(InsightLeg.Node)));
        var parts = Flows.Facts(Slow(InsightLeg.Dns), 0, _ => null).Single(s => s.Title == "用时").Facts;
        // The parts follow one another and add up to the first byte.
        Assert.Equal([("首字节", Format.Ms(2492)), ("匹配规则", Format.Ms(4)), ("解析域名", Format.Ms(2020)), ("到节点", Format.Ms(296)), ("网站处理", Format.Ms(172))], parts);
        Assert.Equal(2492, parts.Skip(1).Sum(p => double.Parse(p.Value.Split(' ')[0], System.Globalization.CultureInfo.InvariantCulture)));
    }

    /// <summary>Sent another way, a site is asked about again at once: the kernel knows where it goes now.</summary>
    [Fact]
    public async Task ASiteIsAskedAboutAgainOnceTheConfigurationChanged()
    {
        var sample = await Sample.Open();
        var model = new SubjectModel(sample.Store);
        int Asked() => sample.Asked.OfType<InsightSiteQuery>().Count();
        await Sample.Next(a => model.Changed += a, () => model.Show(LinkKey.Site("github.com"), null));
        await Sample.Until(() => Asked() == 1);
        model.Show(LinkKey.Site("github.com"), null);
        Assert.Equal(1, Asked());
        sample.Tell(new Notice.ConfigApplied { Generation = sample.Store.Info!.Generation + 1, Data = new() { Generation = sample.Store.Info.Generation + 1, Source = HistorySource.OverlayAdded } });
        model.Show(LinkKey.Site("github.com"), null);
        await Sample.Until(() => Asked() == 2);
    }

    /// <summary>The kernel says which host of a site to test, and the result says it too.</summary>
    [Fact]
    public async Task TheHostTheKernelNamesIsTested()
    {
        var store = (await Sample.Open()).Store;
        var model = new SubjectModel(store);
        async Task<InsightSiteDetail> Detail(string site) => await store.Connection.Call(Methods.InsightSite, new InsightSiteQuery { Site = site });
        model.Show(LinkKey.Site("google.com"), null);
        var google = await Detail("google.com");
        await model.Try(google);
        Assert.Equal((null, "google.com", google.TestTarget[..^4], true, "能打开 236 ms，最慢的是到网站"), (model.Test.Testing, model.Test.Tested!.Key, model.Test.Tested.Host, model.Test.Tested.Opens, model.Test.Tested.Said));
        // The way it went has its time among the site's ways out, where connections were too few to tell.
        var way = model.Test.Tested.Way!;
        double? Now(InsightSiteDetail d) => SubjectLive.Tested(d, way).Outbounds.First(o => o.Outbound == way.Outbound).Response.NowMs;
        var few = google with { Outbounds = [.. google.Outbounds.Where(o => o.Outbound != way.Outbound), way with { Response = new() { Enough = false, Samples = 0 }, Segments = null }] };
        Assert.Equal(236, Now(few));
        Assert.Equal(236, Now(google with { Outbounds = [] }));
        Assert.Equal(99, Now(google with { Outbounds = [way with { Response = way.Response with { NowMs = 99 } }] }));
        model.Show(LinkKey.Site("github.com"), null);
        Assert.Null(model.Test.Tested);
        await model.Try(await Detail("github.com") with { TestTarget = "github.com:8443" });
        Assert.Equal(new("github.com", "github.com:8443", false, "打不开 · 出站超时", null), model.Test.Tested);
    }

    [Fact]
    public void ANameTheDnsServerBlocksDidNotFail()
    {
        var row = FlowRow.Of(Row(1, outcome: FlowOutcome.Done).Flow with { End = new() { Reason = FlowEndReason.Error, Error = "connect: dns", Code = ReasonCode.DnsBlocked } });
        Assert.Equal((FlowOutcome.Refused, "被 DNS 拦截", "a"), (row.Outcome, row.Ending, row.Names.Exit.Key.Name));
        var live = SubjectLive.Of([row], LinkKey.Site("github.com"), _ => true);
        Assert.Equal((1, false, null), (live.Blocked, live.Fails, live.Troubled));
    }

    [Fact]
    public async Task EveryKindOfNameHasADayBehindIt()
    {
        var sample = await Sample.Open();
        var insight = new InsightModel(sample.Store);
        insight.Open();
        await Sample.Until(() => insight.Connections.Loaded);
        foreach (var axis in Enum.GetValues<FlowAxis>())
        {
            insight.Connections.Axis = axis;
            foreach (var group in insight.Connections.Listing.Groups.Where(g => g.Point.Key != LinkKey.Refused))
            {
                insight.Connections.Follow([group.Point]);
                await Sample.Until(() => insight.Subject.Answer is not null || insight.Subject.Empty);
                Assert.True(insight.Subject.Answer is not null || group.Point.Title is "example.com" or "example.net", group.Point.Title);
            }
        }
        insight.Close();
    }
}

/// <summary>The ways between the two pages.</summary>
[Collection("clock")]
public class InsightTests
{
    private static async Task<InsightModel> Open()
    {
        var insight = new InsightModel((await Sample.Open()).Store);
        insight.Open();
        insight.Visit(InsightView.Discoveries);
        await Sample.Until(() => insight.Discovery is { Loaded: true, Overview: not null } && insight.Connections.Loaded);
        return insight;
    }

    [Fact]
    public async Task ANameLeadsToItsConnectionsAndBack()
    {
        var insight = await Open();
        insight.Choose([new(LinkKey.Site("github.com"), "GitHub")], failed: true);
        Assert.Equal((InsightView.Connections, FlowAxis.Site, FlowScopeView.Failed, true), (insight.View, insight.Connections.Axis, insight.Connections.View, insight.FromDiscovery));
        // Failures alike are one row.
        Assert.Equal((2, 13), (insight.Connections.Listing.Rows.Count, insight.Connections.Listing.Rows.Sum(r => Math.Max(1, r.Tries.Count))));
        insight.Return();
        Assert.Equal((InsightView.Discoveries, false), (insight.View, insight.FromDiscovery));
        insight.Close();
    }

    /// <summary>The window was closed a while ago: what it listed is let go, and it opens again where it was.</summary>
    [Fact]
    public async Task ForgottenConnectionsAreReadAgainWhereItWasLeft()
    {
        var insight = await Open();
        insight.Choose([new(LinkKey.Site("github.com"), "GitHub")], failed: true);
        int listed = insight.Connections.Listing.Rows.Count;
        insight.Close();
        insight.Connections.Forget();
        Assert.Equal((0, false), (insight.Connections.Listing.Within.Count, insight.Connections.Loaded));
        insight.Open();
        await Sample.Until(() => insight.Connections.Loaded);
        Assert.Equal((InsightView.Connections, FlowScopeView.Failed, true, listed), (insight.View, insight.Connections.View, insight.FromDiscovery, insight.Connections.Listing.Rows.Count));
        insight.Close();
    }

    /// <summary>The page on screen, chosen again, shows all of it.</summary>
    [Fact]
    public async Task ChoosingThePageOnScreenClearsWhatNarrowsIt()
    {
        var insight = await Open();
        insight.Discovery.Search = "x";
        insight.Discovery.Select(2);
        insight.Visit(InsightView.Discoveries);
        Assert.Equal(("", null), (insight.Discovery.Search, insight.Discovery.Selection));
        insight.Choose([new(LinkKey.Site("github.com"), "GitHub")]);
        insight.Visit(InsightView.Connections);
        Assert.False(insight.Connections.IsNarrowed || insight.FromDiscovery);
        insight.Close();
    }

    /// <summary>One who comes from the home page finds all of it, whichever of the two was left and what was looked for then.</summary>
    [Fact]
    public async Task ComingFromElsewhereStartsWithoutTheLastSearch()
    {
        var insight = await Open();
        insight.Discovery.Search = "x";
        insight.Visit(InsightView.Connections);
        insight.Visit(InsightView.Discoveries);
        Assert.Equal("x", insight.Discovery.Search);
        insight.Visit(InsightView.Connections);
        insight.Enter(InsightView.Discoveries);
        Assert.Equal((InsightView.Discoveries, ""), (insight.View, insight.Discovery.Search));
        insight.Close();
    }

    [Fact]
    public async Task TheConnectionsOfAProblemStandInForTheListUntilTheyAreLeft()
    {
        var insight = await Open();
        insight.Connections.Search = "github";
        int before = insight.Connections.Listing.Rows.Count;
        insight.Discovery.Select(1);
        await Sample.Until(() => insight.Discovery.Kept > 0);
        await insight.ShowConnections(insight.Discovery.Selected!);
        Assert.Equal(("tokyo-naive 变慢", "", true), (insight.Connections.Evidence!.Title, insight.Connections.Search, insight.FromDiscovery));
        Assert.Equal(insight.Discovery.Kept, (ulong)insight.Connections.Listing.Rows.Sum(r => Math.Max(1, r.Tries.Count)));
        Assert.All(insight.Connections.Listing.Rows, r => Assert.Equal("tokyo-naive", r.Exit));
        insight.Connections.Evidence = null;
        Assert.Equal(("github", before), (insight.Connections.Search, insight.Connections.Listing.Rows.Count));
        insight.Close();
    }

    [Fact]
    public async Task TheDayAddsUp()
    {
        var overview = (await Open()).Discovery.Overview!;
        Assert.Equal((96, overview.DownloadedBytes), (overview.Bars.Count, overview.Bars.Aggregate(0UL, (n, b) => n + b.DownloadedBytes)));
    }
}
