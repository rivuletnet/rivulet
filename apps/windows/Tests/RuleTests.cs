using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

[Collection("clock")]
public class RuleTests
{
    private static JsonElement Json(string text) => JsonDocument.Parse(text).RootElement;

    [Theory]
    [InlineData("""{"domain_suffix":["example.com"],"to":"proxy"}""", "域名后缀 example.com")]
    [InlineData("""{"network":["udp"],"not":{"port":53},"to":"udp"}""", "UDP · 端口 ≠ 53")]
    [InlineData("""{"ip_is_private":true}""", "私有地址")]
    [InlineData("""{"mode":"global"}""", "模式 全局")]
    [InlineData("""{"domain":["a.example","b.example","c.example","d.example"]}""", "域名 a.example、b.example 等 4 个")]
    [InlineData("""{"any":[{"port":1},{"domain":["a.example"]}]}""", "端口 1 或 域名 a.example")]
    [InlineData("""{"any":[{"port":1,"network":["udp"]},{"ip_is_private":true}],"to":"a"}""", "任一：端口 1 · UDP、私有地址")]
    [InlineData("""{"not":{"all":[{"port":1},{"network":["udp"]}]}}""", "不满足：同时：端口 1、UDP")]
    [InlineData("""{"protocol":["bittorrent"],"network_type":["wifi"],"wifi_ssid":["Home"]}""", "BT 下载 · 网络类型 Wi-Fi · Wi-Fi 名 Home")]
    [InlineData("""{"to":"direct"}""", "所有连接")]
    public void ConditionsReadAsOneLine(string rule, string expected) => Assert.Equal(expected, RuleText.Summary(Json(rule)));

    [Theory]
    [InlineData("example.com", "example.com:443")]
    [InlineData("http://example.com/path", "example.com:80")]
    [InlineData("192.0.2.1:53", "192.0.2.1:53")]
    [InlineData("2001:db8::1", "[2001:db8::1]:443")]
    [InlineData("ads", null)]
    [InlineData("1.2.3", null)]
    [InlineData("example sites", null)]
    public void OnlyHostsAreAsked(string typed, string? expected) => Assert.Equal(expected, RuleText.Destination(typed));

    [Theory]
    [InlineData("""{"name":"udp","network":["udp"],"not":{"port":[53]},"to":"udp"}""")]
    [InlineData("""{"any":[{"port":1}],"disabled":true,"action":"reject","method":"drop"}""")]
    [InlineData("""{"port":[80,443],"not":{"any":[{"domain":["a.example"]},{"mode":["global"]}]},"to":"direct"}""")]
    public void AnUntouchedDraftIsTheSameRule(string rule) => Assert.True(JsonElement.DeepEquals(Json(rule), new RuleDraft(Json(rule)).Rule));

    [Fact]
    public void ADraftSaysWhatIsMissing()
    {
        var draft = new RuleDraft { Outbound = "proxy" };
        Assert.NotNull(draft.Problem([]));
        draft.Rows[0].Text = " ，";
        Assert.NotNull(draft.Problem([]));
        draft.Rows[0].Text = "example.com, example.org";
        Assert.Null(draft.Problem([]));
        Assert.Equal("""{"domain_suffix":["example.com","example.org"],"to":"proxy"}""", draft.Rule.GetRawText());
        draft.Name = "taken";
        Assert.NotNull(draft.Problem(["taken"]));
    }

    /// <summary>A page's address copied from the browser is the domain it is of.</summary>
    [Theory]
    [InlineData("domain_suffix", "https://www.youtube.com/watch?v=a,b&t=1", "youtube.com")]
    [InlineData("domain", "https://www.youtube.com/watch?v=1", "www.youtube.com")]
    [InlineData("domain_suffix", "https://user@Example.com:8443", "example.com")]
    [InlineData("domain_suffix", "example.com/a#b, example.org", "example.com, example.org")]
    [InlineData("domain_suffix", "www.example.com", "www.example.com")]
    [InlineData("domain_suffix", "https://www.com/", "www.com")]
    [InlineData("domain_suffix", "http://[2001:db8::1]/x", "2001:db8::1")]
    [InlineData("domain_suffix", "https://", "https://")]
    [InlineData("domain_regex", "^https?://a/", "^https?://a/")]
    [InlineData("ip_cidr", "10.0.0.0/8", "10.0.0.0/8")]
    public void APageAddressIsItsDomain(string field, string typed, string expected)
    {
        Assert.Equal(expected, RuleText.Domains(field, typed));
        if (field == "domain_suffix" && expected.Contains('.')) Assert.Equal(expected.Split(", "), new RuleDraft.Row { Field = field, Text = typed }.Values);
    }

    [Fact]
    public async Task ASiteGoesAnotherWayForAWhileOrForGood()
    {
        var (sample, model) = await Open();
        var store = sample.Store;
        model.Open();
        var reroute = new Rerouting(store);
        string file = store.Config!.File.Text!;
        int rules = model.Rules.Count;
        int decides = RouteAnswer.Of(await store.Connection.Call(Methods.RouteExplain, new Explain.Destination { DestinationValue = "www.example.com:443", Network = Network.Tcp, Resolve = true })).Rule!.Value;
        var made = await reroute.Send("example.com", ["www.example.com", "video.example"], "direct");
        Assert.NotNull(made);
        Assert.Equal("example.com 改走 直连", made.Note);
        // A browser would go on over what it has open.
        Assert.Equal(ConnectionPolicy.Disconnect, Assert.Single(sample.Asked.OfType<NewOverlay>()).ConnectionPolicy);
        Assert.InRange(made.ExpiresAtMs!.Value - Clock.Now, 3_500_000UL, 3_600_000UL);
        Assert.Equal("Example 改走 直连，1 小时后换回", reroute.Said("Example", "direct", Life.Hour));
        var rule = reroute.Standing("example.com")!;
        Assert.Equal(decides, rule.Index);
        Assert.Equal("""{"domain_suffix":["example.com","video.example"],"name":"临时：example.com","to":"direct"}""", JsonSerializer.Serialize(JsonSerializer.Deserialize<SortedDictionary<string, JsonElement>>(rule.Rule), new JsonSerializerOptions { Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping }));
        Assert.Equal(file, store.Config.File.Text);
        // Another way takes the place of the first.
        ulong first = store.Config.Generation;
        var again = await reroute.Send("example.com", ["www.example.com"], "proxy");
        Assert.Equal(first + 1, store.Config.Generation);
        Assert.Equal(made.Id, Assert.Single(sample.Asked.OfType<NewOverlay>().Last().ReplacesOverlays!));
        Assert.Empty(sample.Asked.OfType<RemoveOverlay>());
        Assert.Equal(decides, reroute.Standing("example.com")!.Index);
        Assert.Equal(again!.Id, Assert.Single(store.Config.Overlays, o => o.Note!.StartsWith("example.com 改走", StringComparison.Ordinal)).Id);
        Assert.Equal("proxy", DeviceShape.Text(reroute.Standing("example.com")!.Rule, "to"));
        Assert.True(await reroute.Undo(again));
        Assert.Null(reroute.Standing("example.com"));
        await Sample.Until(() => model.Rules.Count == rules);
        // For good it is a rule like the others.
        var kept = await reroute.Send("192.0.2.7", ["192.0.2.7"], "direct");
        Assert.Equal("以后 192.0.2.7 都走 直连", reroute.Kept(kept!, null));
        ulong before = store.Config.Generation;
        Assert.True(await reroute.Keep(kept!, reroute.Keeping(kept!)!));
        Assert.Equal(before + 1, store.Config.Generation);
        Assert.Equal(ConnectionPolicy.Disconnect, sample.Asked.OfType<WritePatch>().Last().ConnectionPolicy);
        Assert.DoesNotContain(store.Config.Overlays, o => o.Id == kept!.Id);
        Assert.Contains(RuleOrigin.List(store.Config), r => r.FileIndex is not null && RuleText.Name(r.Rule) == "192.0.2.7" && r.Rule.GetRawText().Contains("192.0.2.7/32"));
        model.Close();
    }

    private static async Task<(Sample Sample, RulesModel Model)> Open()
    {
        var sample = await Sample.Open();
        var model = new RulesModel(sample.Store);
        await Sample.Next(a => model.Changed += a, model.Open);
        model.Close();
        return (sample, model);
    }

    [Fact]
    public async Task RulesKnowWhereTheyComeFrom()
    {
        var (_, model) = await Open();
        Assert.Equal(10, model.Rules.Count);
        Assert.Equal(Enumerable.Range(0, 9).Select(i => (int?)i), model.Rules.Take(9).Select(r => r.FileIndex));
        Assert.Equal(3UL, model.Rules[9].Overlay!.Id);
        Assert.Equal(11, model.Shown.Count);
        Assert.Equal(("代理 → tokyo-naive", "拦截", "丢弃", "直连"), (model.Target(model.Rules[1].Rule), model.Target(model.Rules[3].Rule), model.Target(model.Rules[7].Rule), model.Target(model.Rules[4].Rule)));
    }

    [Fact]
    public async Task AQuestionPointsAtTheRule()
    {
        var (_, model) = await Open();
        model.Search = "www.example.com";
        await model.Ask();
        Assert.Equal(1, model.Answer!.Rule);
        Assert.Equal(["proxy", "tokyo-naive"], model.Answer.Way);
        Assert.Equal(11, model.Shown.Count);
        model.Search = "example.net";
        await model.Ask();
        await model.Resolve();
        Assert.True(model.Shown[^1].Matched);
        // Any other text filters, by name, condition or target.
        model.Search = "sites";
        Assert.Equal(2, model.Shown.Count);
    }

    /// <summary>What is being typed goes to no DNS server; the user has the name looked up, and the way and the rule follow.</summary>
    [Fact]
    public async Task ANameIsLookedUpOnlyWhenTheUserSaysSo()
    {
        var sample = await Sample.Open();
        var model = new RulesModel(sample.Store);
        await Sample.Next(a => model.Changed += a, model.Open);
        bool?[] Asked() => [.. sample.Asked.OfType<Explain.Destination>().Select(e => e.Resolve)];
        model.Search = "example.n";
        await model.Ask();
        Assert.Equal((true, "待解析域名", false, 2), (model.Answer!.Unresolved, model.Answer.Note, model.Answer.Decided, model.Answer.Waits));
        Assert.DoesNotContain(model.Shown, r => r.Matched);
        // Enter comes before the answer.
        model.Search = "example.net";
        _ = model.Ask();
        await model.Resolve();
        Assert.Equal((false, true, "203.0.113.10", false), (model.Answer.Unresolved, model.Answer.Decided, model.Answer.Note, model.Resolving));
        Assert.Equal(["proxy", "tokyo-naive"], model.Answer.Way);
        Assert.True(model.Shown[^1].Matched);
        // There is nothing left to look up, and nothing where the rules go by the name.
        await model.Resolve();
        model.Search = "www.example.com";
        await model.Ask();
        await model.Resolve();
        Assert.Equal([false, false, true, false], Asked());
        model.Close();
    }

    /// <summary>What was said of a destination is not left standing beside the rules it no longer follows.</summary>
    [Fact]
    public async Task TheAnswerFollowsTheRules()
    {
        var sample = await Sample.Open();
        var model = new RulesModel(sample.Store);
        await Sample.Next(a => model.Changed += a, model.Open);
        model.Search = "news.example.com";
        await model.Ask();
        var before = model.Answer!.Way;
        Assert.NotEqual(["direct"], before);
        void Applied(HistorySource source) => sample.Tell(new Notice.ConfigApplied { Generation = sample.Store.Generation!.Value, Data = new() { Generation = sample.Store.Generation.Value, Source = source } });
        var sent = await new Rerouting(sample.Store).Send("news.example.com", [], "direct");
        Applied(HistorySource.OverlayAdded);
        await Sample.Until(() => model.Answer?.Way is ["direct"]);
        Assert.True(await new Rerouting(sample.Store).Undo(sent!));
        Applied(HistorySource.OverlayRemoved);
        await Sample.Until(() => model.Answer?.Way.SequenceEqual(before) == true);
        model.Close();
    }

    [Fact]
    public async Task ChangesGoToTheFileOrOnTopOfIt()
    {
        var (sample, model) = await Open();
        var desk = new EditDesk(sample.Store);
        var rule = Json("""{"domain":["new.example"],"to":"direct"}""");
        async Task Settle()
        {
            await sample.Store.LoadConfig();
            await sample.Store.LoadInfo();
            model.Open();
            model.Close();
        }
        Assert.True(await desk.Run(model.Add(0, rule), Life.Hour));
        await Settle();
        Assert.Equal((11, null), (model.Rules.Count, model.Rules[0].FileIndex));
        Assert.NotNull(model.Rules[0].Overlay);
        await new Rerouting(sample.Store).Undo(model.Rules[0].Overlay!);
        await Settle();
        Assert.Equal((10, 0), (model.Rules.Count, model.Rules[0].FileIndex));
        Assert.True(await desk.Run(model.Add(0, rule)));
        await Settle();
        Assert.Equal((11, 0), (model.Rules.Count, model.Rules[0].FileIndex));
        Assert.True(await desk.Run(RulesModel.Disable(model.Rules[1], true)));
        await Settle();
        Assert.True(RuleText.Disabled(model.Rules[1].Rule));
        // Down past one of the file's and up again; the last is a temporary rule.
        string[] Names() => [.. model.Rules.Select(r => RuleText.Name(r.Rule) ?? "")];
        string[] before = Names();
        var moved = model.Rules[2];
        Assert.True(await desk.Run(RulesModel.Move(moved, new(4, true))));
        await Settle();
        Assert.Equal([.. before[..2], before[3], before[4], before[2], .. before[5..]], Names());
        Assert.Equal((4, 4), (model.Rules[4].Index, model.Rules[4].FileIndex));
        Assert.True(await desk.Run(RulesModel.Move(model.Rules[4], new(2, false))));
        await Settle();
        Assert.Equal(before, Names());
        // A rule somebody else removed meanwhile is not mistaken for its neighbour.
        Assert.True(await desk.Run(RulesModel.Remove(moved)));
        await Settle();
        Assert.False(await desk.Run(RulesModel.Remove(moved)));
        Assert.NotNull(sample.Store.ActionError);
    }

    /// <summary>What the kernel finds is said in the app's words, and only a rule that never matches is a warning.</summary>
    [Fact]
    public void SaysWhatIsWrongWithARule()
    {
        static RuleTrouble Of(FindingLevel level, ulong? by = null, string? name = null) =>
            RulesModel.Finding(new() { Level = level, Message = "kernel's words", Policy = "route", Rule = 3, ShadowedBy = by, ShadowedByName = name });
        Assert.Equal(new("被第 2 条「公司」挡住", true), Of(FindingLevel.Warning, 1, "公司"));
        Assert.Equal(new("被第 1 条挡住", true), Of(FindingLevel.Warning, 0));
        Assert.Equal(new("不会命中", true), Of(FindingLevel.Warning));
        Assert.Equal(new("只对直接用 IP 访问的连接有效", false), Of(FindingLevel.Hint));
    }
}
