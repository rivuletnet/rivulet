using System.Collections.Concurrent;
using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

[Collection("clock")]
public sealed class ConfigTests
{
    private static JsonElement Json(string text) => ConfigText.Parse(text)!.Value;

    [Fact]
    public void WhatIsReadOfATextHasNoComments()
    {
        var read = ConfigText.Parse("{\n  // where it goes\n  \"rules\": [{ \"to\": \"direct\", /* always */ }, ],\n}")!.Value;
        Assert.Equal("""{"rules":[{"to":"direct"}]}""", System.Text.Json.Nodes.JsonNode.Parse(read.GetRawText())!.ToJsonString());
        Assert.Null(ConfigText.Parse("[1]"));
        Assert.Null(ConfigText.Parse("{"));
    }

    [Fact]
    public void ReadsJsonc()
    {
        Assert.Equal(1, Json("{ // one\n \"a\": 1, /* two */ }").GetProperty("a").GetInt32());
        Assert.Null(ConfigText.Parse("{ \"a\": }"));
        Assert.Null(ConfigText.Parse("[]"));
        Assert.False(ConfigText.Differs("{}\n", "{}"));
        Assert.False(ConfigText.Differs("{\n}\n", "{\r\n}"));
        Assert.True(ConfigText.Differs("{}", "{ }"));
    }

    [Fact]
    public void ColorsLines()
    {
        var lines = CodeText.Lines("{\r\n  // say \"hi\"\n  \"port\": -1.5e3, /* a\nb */ \"s\\\"x\": [\"v\", true]\n}\n");
        Assert.Equal([1, 2, 3, 4, 5], lines.Select(l => l.Number));
        Assert.Equal(["{", "  // say \"hi\"", "  \"port\": -1.5e3, /* a", "b */ \"s\\\"x\": [\"v\", true]", "}"], lines.Select(l => l.Text));
        Assert.Equal(CodeKind.Comment, lines[1].Pieces[1].Kind);
        Assert.Equal([("\"port\"", CodeKind.Key), ("-1.5e3", CodeKind.Number), ("/* a", CodeKind.Comment)], lines[2].Pieces.Where(p => p.Kind != CodeKind.Plain));
        Assert.Equal([CodeKind.Comment, CodeKind.Key, CodeKind.String, CodeKind.Number], lines[3].Pieces.Select(p => p.Kind).Where(k => k != CodeKind.Plain));
        // Unfinished text ends where it ends.
        Assert.Equal("\"open", Assert.Single(CodeText.Lines("\"open")).Text);
        Assert.Equal("\"a\\", Assert.Single(CodeText.Lines("\"a\\")).Text);
        Assert.Single(CodeText.Lines(""));
        // Lines that came or went above the one being read move it; those below do not.
        Assert.Equal((4, 1, 0, 1), (CodeText.Moved("a\nb\nc", "x\ny\na\nb\nc", 2), CodeText.Moved("a\nb\nc", "a\nb\nc\nd", 1), CodeText.Moved("a\nb\nc", "c", 2), CodeText.Moved("a\nb\nc", "a\nx\nc", 1)));
    }

    private static string[] Compared(string from, string to, bool versions = false, params (string Source, string[] Nodes)[] brought) => Said(ConfigDifference.Of(Side(from, brought), Side(to, brought), versions));
    private static ConfigSide Side(string config, (string Source, string[] Nodes)[] brought) => new(Json(config), s => brought.FirstOrDefault(b => b.Source == s).Nodes ?? []);
    private static string[] Said(IReadOnlyList<ConfigDifference> found) => [.. found.Select(d => $"{ConfigContents.Title(d.Part)}：{string.Join("；", d.Lines.Select(l => l.Text))}")];

    /// <summary>What the second has more and less, by name; never a value, as a node carries its password.</summary>
    [Fact]
    public void ComparesByNameWithoutValues()
    {
        string a = """{"nodes":[{"name":"a","password":"secret"},{"name":"b"}],"rules":[{"name":"r","to":"a"}],"final":"a"}""";
        string b = """{"nodes":[{"name":"a","password":"other"},{"name":"c"}],"rules":[{"name":"r","to":"c"},{"domain_suffix":["example.com"],"to":"c"}],"final":"direct","dns":{},"latency":{}}""";
        Assert.Equal(["节点：多 c；少 b；不同 a", "规则：多 域名后缀 example.com；不同 r", "DNS：不同", "默认去向：a → 直连", "其他设置：不同"], Compared(a, b));
        Assert.Empty(Compared(a, a));
        Assert.Empty(Compared("""{"subscriptions":[]}""", "{}"));
        Assert.Equal(["节点：顺序不同"], Compared(a, """{"nodes":[{"name":"b"},{"name":"a","password":"secret"}],"rules":[{"name":"r","to":"a"}],"final":"a"}"""));
        // Of many three are named, the rest stand in the hint.
        var many = Assert.Single(ConfigDifference.Of(new(Json("{}")), new(Json("""{"rule_sets":[{"name":"1"},{"name":"2"},{"name":"3"},{"name":"4"}]}"""))));
        Assert.Equal([new("多 1、2、3 等 4 个", "1、2、3、4")], many.Lines);
    }

    /// <summary>One followed and one of the user's own with the same provider among its subscriptions: the nodes are the same, and the other's are more.</summary>
    [Fact]
    public void ComparesNodesThatSubscriptionsBring()
    {
        string followed = """{"managed":{"url":"https://far.example/a"},"nodes":[{"name":"东京","password":"x"},{"name":"香港"}],"groups":[{"name":"节点选择","type":"selector","members":["东京","香港"]}],"rules":[{"domain":["a.example"],"to":"节点选择"}],"final":"节点选择"}""";
        string own = """{"subscriptions":[{"name":"far","url":"https://far.example/a"},{"name":"boat","url":"https://boat.example/b"}],"groups":[{"name":"节点选择","members":[{"subscription":"far"}]}],"rules":[{"domain":["a.example"],"to":"节点选择"}],"final":"节点选择"}""";
        (string, string[])[] brought = [("far", ["far/东京", "far/香港"]), ("boat", ["boat/东京", "boat/大阪"])];
        // Another of the same name is called in full.
        Assert.Equal(["节点来源：多 boat", "节点：多 boat/东京、大阪"], Compared(followed, own, false, brought));
        Assert.Equal(["节点来源：少 boat", "节点：少 boat/东京、大阪"], Compared(own, followed, false, brought));
        // Made one's own or the provider's again, a version has the nodes and groups it had.
        Assert.Equal(["规则：跟随机场 → 自定义"], Compared(followed, own, true, brought));
        Assert.Equal(["规则：自定义 → 跟随机场"], Compared(own, followed, true, brought));
        // Another provider, with a group that takes in more.
        string other = own.Replace("""[{"subscription":"far"}]""", """[{"subscription":"far"},{"subscription":"boat","include":"大"}]""").Replace("https://far.example/a", "https://far.example/c");
        Assert.Equal(["节点来源：多 far、boat；少 far.example", "节点：多 boat/东京、大阪", "选择组：不同 节点选择"], Compared(followed, other, false, brought));
    }

    [Theory]
    [InlineData("日常", true)]
    [InlineData(" ", false)]
    [InlineData(".x", false)]
    [InlineData("a/b", false)]
    [InlineData("a:b", false)]
    [InlineData("默认", false)]
    public void ChecksNames(string name, bool good) => Assert.Equal(good, ImportPlan.Allowed(name));

    [Fact]
    public void NamesImports()
    {
        Assert.Equal("a.yaml 2", ImportPlan.Name("a.yaml", new HashSet<string> { "a.yaml" }));
        Assert.Equal("导入的配置", ImportPlan.Name("..", new HashSet<string>()));
        Assert.Equal("sub.example.com", ImportPlan.Host("https://sub.example.com/x?token=1"));
    }

    /// <summary>The cases that every client keeps to.</summary>
    [Fact]
    public void KnowsWhatIsMeantAsAnAddress()
    {
        var cases = System.Text.Json.Nodes.JsonNode.Parse(File.ReadAllText(Path.Combine(AppContext.BaseDirectory, "cases", "addresses.json")))!["cases"]!.AsArray();
        Assert.NotEmpty(cases);
        foreach (var item in cases)
        {
            string text = (string)item!["text"]!;
            string? address = (string?)item["address"], problem = (string?)item["problem"];
            Assert.Equal((text, address, (string?)item["broken"]), (text, WebAddress.Complete(text), WebAddress.Broken(text)));
            if (address is not null || problem is not null) Assert.Equal((text, problem), (text, WebAddress.Problem(text)));
        }
    }

    [Fact]
    public void SaysWhatAnAddressLacks()
    {
        foreach (var (text, problem) in new[]
        {
            ("", "还没填地址"), ("htt", "https:// 后面缺域名"), ("https://", "https:// 后面缺域名"), ("airport", ReasonText.Phrase("import.invalid_url", null)),
        }) Assert.Equal((text, problem), (text, WebAddress.Problem(text)));
        Assert.Equal(("https:// 后面缺域名", null), (WebAddress.Broken("https://"), WebAddress.Broken("airport")));
    }

    /// <summary>One whose subscription ran out is not kept before the user was told.</summary>
    [Fact]
    public async Task SaysBeforehandThatASubscriptionRanOut()
    {
        var sample = await Sample.Open();
        var model = new ImportModel(sample.Store);
        await model.Read("https://sub.example.net/expired");
        Assert.Equal((false, "订阅已到期"), (model.Kept, model.Result?.Expired));
        await model.KeepProfile();
        Assert.Equal((true, null), (model.Kept, model.Error));
    }

    [Fact]
    public void SaysWhatIsLeftOfAPlan()
    {
        Assert.Equal("", ProviderPlan.Text(null));
        Assert.Equal($"剩余 60 B / 100 B · {Format.Date(1_797_249_600_000)} 到期", ProviderPlan.Text(new() { Total = 100, Upload = 10, Download = 30, Expire = 1_797_249_600 }));
        Assert.Equal("剩余 0 B / 100 B", ProviderPlan.Text(new() { Total = 100, Download = ulong.MaxValue, Upload = 1, Expire = 0 }));
        // As the panel of the provider counts it.
        Assert.Equal("剩余 150 GB / 200 GB", ProviderPlan.Text(new() { Total = 200UL << 30, Download = 50UL << 30 }));
        Assert.Equal(("1000 GB", "1.00 TB"), (Format.Plan(1000L << 30), Format.Plan(1L << 40)));
        Assert.Equal(("订阅已到期", null, null), (ProviderPlan.Expired(new() { Expire = 10 }, 10_000), ProviderPlan.Expired(new() { Expire = 11 }, 10_000), ProviderPlan.Expired(new() { Expire = 0 }, 10_000)));
    }

    /// <summary>The list of configurations and the card under it say one time: when the provider last answered.</summary>
    [Fact]
    public void SaysWhenAProviderLastAnswered()
    {
        ProfileInfo profile = new() { Name = "a", Current = false, Source = "https://sub.example.com/a", ModifiedAtMs = 100, UpdatedAtMs = 100, CheckedAtMs = 700 };
        ManagedStatus status = new() { Source = "https://sub.example.com/a", UpdatedAtMs = 100, CheckedAtMs = 700 };
        Assert.Equal((700UL, 700UL), (profile.CurrentMs, status.CurrentMs));
        // The kernel leaves the time out once a check failed.
        var failure = status with { CheckedAtMs = 900, Failure = new() { Category = RuleSetErrorKind.Timeout, Code = ReasonCode.DownloadTimeout, Error = "", NextAttemptMs = 1000 } };
        Assert.Equal((100UL, 100UL), ((profile with { CheckedAtMs = null }).CurrentMs, failure.CurrentMs));
        Assert.Equal(300UL, (profile with { Source = null, ModifiedAtMs = 300 }).CurrentMs);
    }

    /// <summary>What was imported is said to be in use only while it is.</summary>
    [Fact]
    public void WhatIsSaidToBeInUseIsOverOnceItIsNot()
    {
        SaidInUse said = new("b", "a");
        Assert.False(said.Over("a"));
        Assert.False(said.Over("b"));
        Assert.True(said.Over("a"));
        Assert.True(new SaidInUse("b", "b").Over("c"));
    }

    [Fact]
    public void AnEndThatIsNearIsMarked()
    {
        const ulong now = 1_797_249_600_000;
        static (string, bool)? Ending(double days) => ProviderPlan.Ending(new() { Expire = (ulong)(now / 1000 + days * 86_400) }, now);
        Assert.Equal(($"{Format.Date(now + 8 * 86_400_000UL)} 到期", false), Ending(8));
        Assert.Equal(("6 天后到期", true), Ending(6));
        Assert.Equal(("4 天后到期", true), Ending(3.1));
        Assert.Equal(("5 小时后到期", true), Ending(5.0 / 24));
        Assert.Equal(("订阅已到期", true), Ending(-1));
        Assert.Null(ProviderPlan.Ending(new(), now));
    }

    [Fact]
    public void SaysOfASubscriptionWhatIsLeftBeforeWhenItWasRead()
    {
        const ulong now = 1_797_249_600_000;
        static SourceLine Of(UserInfo? info, ReasonCode? code = null, string? error = null, string? unasked = null) => SourceLine.Of(new(new()
        {
            Name = "shop", Type = RuleSetType.Remote, Nodes = 1, Skipped = [], Userinfo = info, UpdatedMs = now - 7_200_000, CheckedMs = now - 7_200_000,
            Code = code, Error = error, Params = new Dictionary<string, JsonElement> { ["status"] = JsonSerializer.SerializeToElement(401) },
        }), now, unasked);
        var plan = Of(new() { Total = 200UL << 30, Download = 50UL << 30, Expire = now / 1000 + 86_400 * 3 });
        Assert.Equal(("剩余 150 GB", "3 天后到期", true, "共 200 GB", 0.75, null), (plan.Said, plan.Ends, plan.Near, plan.Total, plan.Left, plan.Failure));
        Assert.Equal((null, "3 天后到期"), Of(new() { Expire = now / 1000 + 86_400 * 3 }) is var ends ? (ends.Said, ends.Ends) : default);
        Assert.Equal(("2 小时前更新", null, null), Of(null) is var bare ? (bare.Said, bare.Ends, bare.Left) : default);
        var refused = Of(null, ReasonCode.DownloadRefused, "HTTP 401");
        Assert.Null(refused.Failure);
        Assert.False(refused.Address);
        Assert.Equal("服务器拒绝了请求，仍在用 2 小时前的内容", refused.Note);
        Assert.False(Of(null, ReasonCode.DownloadTimeout, "timeout").Address);
        Assert.Equal(("更新失败：没连上", false), Of(null, ReasonCode.DownloadRefused, "HTTP 401", "没连上") is var unasked ? (unasked.Failure, unasked.Address) : default);
    }

    /// <summary>The provider of the whole configuration has its interval and format in the tip, and no address to change.</summary>
    [Fact]
    public async Task SaysOfAProviderWhatItSaysOfASubscription()
    {
        var sample = await Sample.Open(SampleKernel.Managed);
        var model = new ConfigModel(sample.Store);
        await Sample.Next(done => model.Changed += done, model.Open);
        var line = Assert.Single(model.Lines(Clock.Now));
        Assert.Equal(("示例机场", "剩余 136 GB", 0.68, null), (line.Name, line.Said, line.Left, line.Failure));
        Assert.Contains("每 12 小时检查", line.More);
        var status = model.Managed! with { Failure = new() { Category = RuleSetErrorKind.Http, Code = ReasonCode.DownloadNotFound, Error = "HTTP 404", Params = new Dictionary<string, JsonElement> { ["status"] = JsonSerializer.SerializeToElement(404) }, NextAttemptMs = Clock.Now + 3_600_000 } };
        var cached = SourceLine.Of(status, Clock.Now);
        Assert.NotNull(cached.Note);
        Assert.Null(cached.Failure);
        var failed = SourceLine.Of(status with { UpdatedAtMs = null }, Clock.Now);
        Assert.Equal(("更新失败：网址不对或已失效", false), (failed.Failure, failed.Address));
        Assert.EndsWith("1 小时后重试", failed.Why);
        var update = model.UpdateManaged();
        Assert.True(model.Checking);
        await update;
        Assert.False(model.Checking);
    }

    [Fact]
    public async Task OneThatFollowsAnotherDeviceSaysNothingOfItsSubscriptions()
    {
        var sample = await Sample.Open(SampleKernel.Followed);
        var model = new ConfigModel(sample.Store);
        await Sample.Next(done => model.Changed += done, model.Open);
        await Sample.Until(() => model.Sources.Count > 0);
        Assert.Empty(model.Lines(Clock.Now));
    }

    [Fact]
    public async Task EachSubscriptionIsUpdatedByItself()
    {
        var sample = await Sample.Open(SampleKernel.Sources);
        var model = new ConfigModel(sample.Store);
        await Sample.Next(done => model.Changed += done, model.Open);
        await Sample.Until(() => model.Sources.Count == 3);
        Assert.Equal(["airport", "shop", "office"], model.Lines(Clock.Now).Select(l => l.Name));
        Assert.Equal([true, false, false], model.Lines(Clock.Now).Select(l => l.Note is not null));
        sample.Refuses = p => p is SubscriptionUpdate { Name: "shop" } ? "busy" : null;
        var updates = new[] { model.UpdateSource("shop"), model.UpdateSource("airport") };
        // Why it failed before is not said while it is asked again.
        Assert.Equal((true, true, false, null), (model.IsUpdating("shop"), model.IsUpdating("airport"), model.IsUpdating("office"), model.Lines(Clock.Now)[0].Failure));
        await Task.WhenAll(updates);
        Assert.False(model.IsUpdating("shop"));
        Assert.Equal([null, "更新失败：busy", null], model.Lines(Clock.Now).Select(l => l.Failure));
        Assert.NotNull(model.Lines(Clock.Now)[0].Note);
        Assert.Null(sample.Store.ActionError);
        sample.Refuses = _ => null;
        await model.UpdateSource("shop");
        Assert.Null(model.Lines(Clock.Now)[1].Failure);
    }

    [Fact]
    public async Task ReadsAnAddressWithoutItsStart()
    {
        var sample = await Sample.Open();
        var model = new ImportModel(sample.Store);
        await model.Read("10.0.0.2/sub");
        Assert.Equal((false, "缺开头的 https:// 或 http://"), (model.Kept, model.Error));
        await model.Read("sub.example.net/clash?token=1");
        Assert.Equal((true, null), (model.Kept, model.Error));
        var view = await sample.Store.Connection.Call(Methods.ConfigGet);
        Assert.Equal("https://sub.example.net/clash?token=1", view.File.Config.GetProperty("managed").GetProperty("url").GetString());
    }

    [Fact]
    public void AddsNodesWithoutTakingOver()
    {
        var nodes = new[] { Json("""{"name":"a","type":"naive"}"""), Json("""{"name":"n","type":"naive"}""") };
        var file = Json("""{"nodes":[{"name":"a"}],"groups":[{"name":"g","members":["a"]}],"rules":[{"to":"g"}],"final":"direct"}""");
        var ops = JsonDocument.Parse(ImportPlan.AddNodes(file, nodes, "g", ComponentChange.Names(file))).RootElement.EnumerateArray().ToList();
        Assert.Equal(["a 2", "n", "g"], ops.Select(o => o.GetProperty("name").GetString()));
        Assert.Equal(["a", "a 2", "n"], ops[2].GetProperty("value").GetProperty("members").EnumerateArray().Select(m => m.GetString()));
        // A configuration that routes nothing yet begins to use them.
        var first = JsonDocument.Parse(ImportPlan.AddNodes(Json("""{"final":"direct"}"""), nodes, "新组", [])).RootElement.EnumerateArray().ToList();
        Assert.Equal(("set", "final", "新组"), (first[^1].GetProperty("op").GetString(), first[^1].GetProperty("section").GetString(), first[^1].GetProperty("value").GetString()));
    }

    [Theory]
    [InlineData("en")]
    [InlineData("ru")]
    [InlineData("zh")]
    public async Task GroupAndProfileNamesAreIndependentOfLanguage(string language)
    {
        System.Globalization.CultureInfo.CurrentUICulture = L.Culture(language);
        var sample = await Sample.Open();
        sample.Refuses = p => p is ConfigImportInput ? "links" : null;
        var model = new ImportModel(sample.Store);
        const string link = "tsubasa://PASSWORD@server.example:15300?obfs=tls&ip=10.9.0.2/24";
        await model.Read($"{link}#Node\n{link}#Узел\n{link}#导入的节点");
        Assert.Equal("导入的节点 2", model.Offered);
        Assert.Contains("proxy", model.Groups);
        Assert.Equal("导入的配置 2", ImportPlan.Name("", new HashSet<string> { "导入的配置" }));
        Assert.Equal("Узел", ImportPlan.Name("Узел", new HashSet<string>()));
        var file = Json("""{"final":"direct"}""");
        var patch = ImportPlan.AddNodes(file, model.Result!.Nodes, model.Offered!, ComponentChange.Names(file));
        var ops = JsonDocument.Parse(patch).RootElement.EnumerateArray().ToList();
        Assert.Equal(["Node", "Узел", "导入的节点"], ops[^2].GetProperty("value").GetProperty("members").EnumerateArray().Select(m => m.GetString()));
        Assert.Equal(model.Offered, ops[^2].GetProperty("name").GetString());
        Assert.Equal(model.Offered, ops[^1].GetProperty("value").GetString());
    }

    [Fact]
    public void NewGroupReservesNamesBeforeNumberingNodes()
    {
        var file = Json("""
            {"nodes":[{"name":"导入的节点"}],"endpoints":[{"name":"导入的节点 2"}],
             "subscriptions":[{"name":"导入的节点 3"}],"groups":[{"name":"导入的节点 4","members":["direct"]}],
             "final":"导入的节点 4"}
            """);
        var nodes = new[] { Json("""{"name":"导入的节点 5"}"""), Json("""{"name":"导入的节点"}""") };
        var taken = ComponentChange.Names(file);
        var group = ImportPlan.GroupName(ImportPlan.NewGroup, nodes, taken);
        Assert.Equal("导入的节点 6", group);
        var patch = ImportPlan.AddNodes(file, nodes, group, taken);
        var ops = JsonDocument.Parse(patch).RootElement.EnumerateArray().ToList();
        Assert.Equal(["导入的节点 5", "导入的节点 7", group], ops.Select(o => o.GetProperty("name").GetString()));
        Assert.Equal(["导入的节点 5", "导入的节点 7"], ops[^1].GetProperty("value").GetProperty("members").EnumerateArray().Select(m => m.GetString()));
    }

    [Fact]
    public void KeepsANodeListsAddress()
    {
        var blank = Json("""{"final":"direct"}""");
        var ops = JsonDocument.Parse(ImportPlan.AddSource(blank, "https://sub.airport.example/x?token=1", "airport", [])).RootElement.EnumerateArray().ToList();
        Assert.Equal(["192.0.2.7", "2001:db8::1", "airport", "localhost"], new[] { "https://192.0.2.7:8443/x", "http://[2001:db8::1]/x", "https://sub.airport.example/x", "http://localhost/x" }.Select(u => ImportPlan.SourceName(ComponentChange.Names(blank), u)));
        Assert.Equal(["南风", "南风 (2)", "example"], new[] { ImportPlan.SourceName(new HashSet<string>(), "https://a.example", "南风"), ImportPlan.SourceName(new HashSet<string> { "南风" }, "https://a.example", "南风"), ImportPlan.SourceName(new HashSet<string>(), "https://a.example.org") });
        Assert.Equal(60, System.Text.Encoding.UTF8.GetByteCount(ImportPlan.SourceName(new HashSet<string>(), "https://a.example", new('风', 33))));
        Assert.Equal([("upsert", "subscriptions"), ("set", "final")], ops.Select(o => (o.GetProperty("op").GetString()!, o.GetProperty("section").GetString()!)));
        Assert.Equal(("remote", "airport"), (ops[0].GetProperty("value").GetProperty("type").GetString(), ops[1].GetProperty("value").GetString()));
        // Into a group that is there, which keeps its members; what the rules decide stays.
        var used = Json("""{"nodes":[{"name":"airport"}],"groups":[{"name":"g","members":["airport"]}],"rules":[{"to":"g"}],"final":"direct"}""");
        ops = [.. JsonDocument.Parse(ImportPlan.AddSource(used, "https://sub.airport.example/x", "g", ComponentChange.Names(used))).RootElement.EnumerateArray()];
        Assert.Equal(["airport (2)", "g"], ops.Select(o => o.GetProperty("name").GetString()));
        Assert.Equal("""{"name":"g","members":["airport",{"subscription":"airport (2)"}]}""", ops[1].GetProperty("value").GetRawText());
    }

    /// <summary>The sample, whose configuration comes when the test lets it.</summary>
    private sealed class Held(SampleKernel kernel) : IKernelConnection
    {
        public ConcurrentQueue<Task> Gates { get; } = [];
        public IAsyncEnumerable<KernelSignal> Signals => kernel.Signals;
        public void Start() => kernel.Start();
        public void Stop() => kernel.Stop();
        public void Subscribe(IReadOnlySet<EventKind> kinds) => kernel.Subscribe(kinds);
        public async Task<R> Call<P, R>(RpcMethod<P, R> method, P parameters, TimeSpan? timeout = null, CancellationToken cancel = default)
        {
            if (method.Name == Methods.ConfigGet.Name && Gates.TryDequeue(out var gate)) await gate;
            return await kernel.Call(method, parameters, timeout, cancel);
        }
    }

    [Fact]
    public async Task AReadThatIsOvertakenEndsWithTheNewerOne()
    {
        var held = new Held(new(live: false));
        var store = new KernelStore(held);
        held.Start();
        store.Handle(new KernelSignal.Status(new ConnectionStatus.Open()));
        await store.Refresh();
        TaskCompletionSource older = new(), newer = new();
        held.Gates.Enqueue(older.Task);
        held.Gates.Enqueue(newer.Task);
        // An event had it read again just as whoever wrote something reads what came of it.
        Task first = store.LoadConfig(), second = store.LoadConfig();
        older.SetResult();
        await Task.Delay(100);
        Assert.False(first.IsCompleted);
        newer.SetResult();
        await Task.WhenAll(first, second).WaitAsync(TimeSpan.FromSeconds(5));
    }

    [Fact]
    public async Task ReadsWhatATextBoxHolds()
    {
        var sample = await Sample.Open();
        var model = new ImportModel(sample.Store);
        await model.Read("// 我的配置\r{\r  \"final\": \"direct\"\r}");
        Assert.Equal("// 我的配置\n{\n  \"final\": \"direct\"\n}", model.Result!.Text);
        model.Fail("文件太大");
        Assert.Equal((false, "文件太大", null), (model.Busy, model.Error, model.Result));
    }

    [Fact]
    public void KeepsTheDevicesOwnSettings()
    {
        var file = Json("""{"$schema":"x","nodes":[{"name":"a"}],"managed":{"url":"https://old.example"},"endpoints":[{"name":"ts"}],"final":"a"}""");
        Assert.Equal(["endpoints", "final"], Json(ImportPlan.Blank(file)).EnumerateObject().Select(p => p.Name));
    }

    [Fact]
    public void SaysWhatAVersionChanged()
    {
        var none = new HistoryChanges
        {
            Items = [], DnsRulesChanged = false, DnsSettingsChanged = false, RouteRulesChanged = false, RouteSettingsChanged = false, SubscriptionsChanged = false,
            LatencyTestChanged = false, ControlChanged = false, RulesMoved = false,
        };
        static string Said(HistoryChanges c, params HistoryLayer[] layers) => ConfigText.Changes(new() { Generation = 2, AppliedAtMs = 1, Source = HistorySource.Write, Changes = c, Changed = layers });
        Assert.Equal("没有实质变化", Said(none));
        Assert.Equal("改了第 2 条规则的注释", Said(none with { RuleNotes = [new() { First = 1, Last = 1 }] }));
        Assert.Equal("改了第 2 至 4 条规则的小标题", Said(none with { RuleNotes = [new() { First = 1, Last = 3 }] }));
        Assert.Equal("改了第 2 至 4 条规则下面的注释", Said(none with { RuleNotes = [new() { First = 1, Last = 3, Below = true }] }));
        Assert.Equal("节点来源变了", Said(none with { SubscriptionsChanged = true }));
        Assert.Equal("测速设置变了，本机设置变了", Said(none with { LatencyTestChanged = true }, HistoryLayer.Device));
        // Whose the rules became comes first.
        HistoryEntry Made(HistorySource source, HistoryChanges c) => new() { Generation = 2, AppliedAtMs = 1, Source = source, Changes = c };
        Assert.Equal(("改回跟随机场", "路由规则变了"), ConfigText.Version(Made(HistorySource.HandBack, none with { RouteRulesChanged = true })));
        Assert.Equal(("改成自定义", ""), ConfigText.Version(Made(HistorySource.Takeover, none)));
        Assert.Equal(("最早的内容", ""), ConfigText.Kept(Made(HistorySource.Startup, none with { RouteRulesChanged = true }), true));
        // Changed by something else before the kernel started again.
        Assert.Equal("路由规则变了", ConfigText.Kept(Made(HistorySource.Startup, none with { RouteRulesChanged = true }), false).Title);
        Assert.Equal("路由规则变了", ConfigText.Kept(Made(HistorySource.Write, none with { RouteRulesChanged = true }), true).Title);
        Assert.Equal(("路由规则变了", "改了配置文件"), ConfigText.Version(Made(HistorySource.Write, none with { RouteRulesChanged = true })));
        // Names are of the first few; the count is of all, and many rules are only counted.
        var many = none with
        {
            RouteRulesChanged = true,
            Items =
            [
                new() { Kind = HistoryKind.Node, Change = HistoryVerb.Added, Count = 320, Names = ["n1", "n2", "n3", "n4"] },
                new() { Kind = HistoryKind.Group, Change = HistoryVerb.Added, Count = 1, Names = ["g"] },
                new() { Kind = HistoryKind.Rule, Change = HistoryVerb.Added, Count = 3, Names = ["ads", "cn"], Rules = [new() { Name = "ads" }] },
            ],
        };
        Assert.Equal("新增 n1、n2、n3 等 321 个，加了 3 条规则", Said(many));
    }

    [Fact]
    public void AVersionSaysWhichRuleAndHowManyNodes()
    {
        var none = new HistoryChanges
        {
            Items = [], DnsRulesChanged = false, DnsSettingsChanged = false, RouteRulesChanged = false, RouteSettingsChanged = false, SubscriptionsChanged = false,
            LatencyTestChanged = false, ControlChanged = false, RulesMoved = false,
        };
        static HistoryChange Rules(HistoryVerb change, params HistoryRule[] rules) => new() { Kind = HistoryKind.Rule, Change = change, Count = (ulong)rules.Length, Names = [], Rules = rules };
        static HistoryChange Source(HistoryVerb change, ulong? nodes) => new() { Kind = HistoryKind.Subscription, Change = change, Count = 1, Names = ["远山网络"], Nodes = nodes };
        HistoryEntry Made(HistorySource source, params HistoryChange[] items) => new()
        {
            Generation = 2, AppliedAtMs = 1, Source = source, Changes = none with { Items = items, RouteRulesChanged = items.Any(i => i.Kind == HistoryKind.Rule), SubscriptionsChanged = items.Any(i => i.Kind == HistoryKind.Subscription) },
        };
        var site = new HistoryRule { Name = "临时：ycombinator.com", To = "direct", Field = "domain_suffix", Values = ["ycombinator.com"], Count = 1 };
        Assert.Equal("ycombinator.com 改走 直连", ConfigText.Changes(Made(HistorySource.Write, Rules(HistoryVerb.Added, site))));
        Assert.Equal("去掉 a.example、b.example 等 5 个的规则，拦截 端口 25", ConfigText.Changes(Made(HistorySource.Write,
            Rules(HistoryVerb.Removed, new HistoryRule { Field = "domain", Values = ["a.example", "b.example"], Count = 5 }),
            Rules(HistoryVerb.Added, new HistoryRule { Field = "port", Values = ["25"], Count = 1, Rejects = true }))));
        Assert.Equal(("改成自定义", "加了「远山网络」的 6 个节点"), ConfigText.Version(Made(HistorySource.Takeover, Source(HistoryVerb.Added, 6))));
        Assert.Equal("去掉「远山网络」，改了 部分连接的规则", ConfigText.Changes(Made(HistorySource.Write, Source(HistoryVerb.Removed, null), Rules(HistoryVerb.Modified, new HistoryRule()))));

        // Another configuration is no change to this one.
        Assert.Equal(("换成「小舟云」", ""), ConfigText.Version(Made(HistorySource.ProfileSwitch) with { Changes = none, Switched = true, Profile = "小舟云" }));
        var note = new HistoryOverlay { Id = 1, Count = 1, Ops = [], Note = "ycombinator.com 改走 直连" };
        Assert.Equal(("ycombinator.com 改走 直连", "临时修改"), ConfigText.Version(Made(HistorySource.OverlayAdded, Rules(HistoryVerb.Added, site)) with { Overlays = [note] }));
        Assert.Equal(("撤销「ycombinator.com 改走 直连」", "临时修改"), ConfigText.Version(Made(HistorySource.OverlayRemoved) with { Changes = none, Ended = [note] }));
        Assert.Equal(("「ycombinator.com 改走 直连」到期", "临时修改"), ConfigText.Version(Made(HistorySource.OverlayExpired) with { Changes = none, Ended = [note] }));
        // One made lasting is said as what it is now.
        Assert.Equal(("ycombinator.com 改走 直连", "改了配置文件"), ConfigText.Version(Made(HistorySource.Write, Rules(HistoryVerb.Added, site)) with { Ended = [note] }));
    }

    [Fact]
    public async Task ReadsAConfigurationInPages()
    {
        var sample = await Sample.Open();
        var first = await sample.Store.Connection.Call(Methods.ConfigGet, new ConfigQuery());
        Assert.NotNull(first.Next);
        var now = await sample.Store.Connection.Call(Methods.ConfigGet);
        var before = await sample.Store.Connection.Call(Methods.ConfigGet, 49);
        Assert.Equal((52UL, 49UL), (now.Generation, before.Generation));
        Assert.NotEmpty(ConfigLine.Between(before.Config, now.Config));
    }

    private static async Task<(Sample Sample, ConfigModel Model)> Opened()
    {
        var sample = await Sample.Open();
        var model = new ConfigModel(sample.Store);
        await Sample.Next(done => model.Changed += done, model.Open);
        return (sample, model);
    }

    [Fact]
    public async Task ShowsSwitchesAndKeepsProfiles()
    {
        var (_, model) = await Opened();
        Assert.Equal(("日常", true, 3), (model.Shown, model.InUse, model.Profiles.Count));
        Assert.Equal((52UL, 4), (model.History[0].Generation, model.History.Count));
        Assert.Equal("修改 tokyo-naive", ConfigText.Changes(model.History[0]));
        Assert.Contains("// 示例配置", model.Text);
        var counts = ConfigContents.Of(model.Config!.Value, model.Store.Catalog);
        Assert.Equal((2, "proxy、udp"), counts.Where(c => c.Part == ConfigPart.Groups).Select(c => (c.Count, c.Names)).Single());

        await Sample.Next(done => model.Changed += () => { if (model.LookedText is not null) done(); }, () => model.Look("测试"));
        Assert.Equal(("测试", false), (model.Shown, model.InUse));
        Assert.NotNull(model.Config);
        await model.Use("测试");
        Assert.True(model.InUse);
        Assert.Equal("已有同名配置", model.Problem("日常"));
        Assert.Null(model.Problem("新的"));
    }

    /// <summary>What shows turns all at once when another one comes into use, after long enough to be seen, and the page never stands empty between.</summary>
    [Fact]
    public async Task ComesIntoUseAllAtOnce()
    {
        var (sample, model) = await Opened();
        model.Look("测试");
        await Sample.Until(() => model.Other?.Config is not null && model.Sources.Count > 0);
        var sources = model.Sources.Select(s => s.Name).ToList();
        var delay = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        TimeSpan? requested = null;
        sample.Store.DisplayDelay = duration =>
        {
            requested = duration;
            return delay.Task;
        };
        ConcurrentQueue<(bool InUse, bool Known, int Sources, bool Busy)> changes = [];
        model.Changed += () => changes.Enqueue((model.InUse, model.Config is not null, model.Sources.Count, model.Busy));
        var switching = model.Use("测试");
        Assert.Equal(KernelStore.Seen, requested);
        Assert.False(switching.IsCompleted);
        Assert.Equal((false, true), (model.InUse, model.Busy));
        delay.SetResult();
        Assert.True(await switching.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.Equal((true, "测试", "测试", false), (model.InUse, model.Shown, model.Current, model.Busy));
        Assert.Equal(sources, model.Sources.Select(s => s.Name));
        var seen = changes.ToArray();
        Assert.All(seen, s => Assert.Equal((true, sources.Count), (s.Known, s.Sources)));
        // Once it is in use it is not taken back.
        Assert.Equal(seen.Select(s => s.InUse).Order(), seen.Select(s => s.InUse));
        Assert.False(seen[0].InUse);
        Assert.Equal((true, false), (seen[^1].InUse, seen[^1].Busy));
        Assert.Null(sample.Store.ActionError);
    }

    /// <summary>One that cannot be used is still looked at as it was, and the reason is told.</summary>
    [Fact]
    public async Task StaysWhenAnotherCannotBeUsed()
    {
        var (sample, model) = await Opened();
        model.Look("测试");
        await Sample.Until(() => model.Other?.Config is not null);
        string text = model.LookedText!;
        sample.Refuses = p => p is ProfileSelection ? "port 7488 is taken" : null;
        Assert.False(await model.Use("测试"));
        Assert.Equal(("测试", false, "日常", text, false), (model.Shown, model.InUse, model.Current, model.LookedText, model.Busy));
        Assert.StartsWith("切换失败", sample.Store.ActionError);
        sample.Refuses = _ => null;
        Assert.True(await model.Use("测试"));
        Assert.Null(sample.Store.ActionError);
    }

    /// <summary>One that is not in use has versions of its own and goes back by itself; what is in use hears nothing of it.</summary>
    [Fact]
    public async Task GoesBackInOneThatIsNotInUse()
    {
        var (sample, model) = await Opened();
        var mine = model.History;
        ulong runs = sample.Store.Info!.Generation;
        model.Look("测试");
        // Not the versions of the one shown before while its own are read.
        Assert.Empty(model.History);
        await Sample.Until(() => model.Other?.Config is not null);
        Assert.Equal(4, model.History.Count);
        Assert.All(model.History, e => Assert.Equal("测试", e.Profile));
        Assert.Equal([true, false, false, false], model.History.Select(model.IsNow));
        Assert.Equal(model.Other!.Config!.Generation, model.History[0].Generation);
        Assert.Equal(("最早的内容", ""), ConfigText.Kept(model.History[^1], true));
        var wanted = model.History[1];
        var then = await model.Version(wanted.Generation);
        await model.Rollback(wanted.Generation);
        await Sample.Until(() => model.History.Count == 5 && model.LookedText == then!.File.Text);
        Assert.Equal((HistorySource.Rollback, true, false), (model.History[0].Source, model.IsNow(model.History[0]), model.InUse));
        Assert.Equal("direct", DeviceShape.Text(model.Config!.Value, "final"));
        // What runs is as it was, and so are its versions.
        model.Look("日常");
        Assert.Equal(mine.Select(e => e.Generation), model.History.Select(e => e.Generation));
        await sample.Store.Refresh();
        Assert.Equal((runs, null), (sample.Store.Info.Generation, sample.Store.ActionError));
    }

    /// <summary>What was changed in a configuration is the same before and after it comes into use, and what runs adds nothing to it.</summary>
    [Fact]
    public async Task ItsVersionsStayAsItComesIntoUse()
    {
        var (sample, model) = await Opened();
        var daily = model.History;
        model.Look("测试");
        await Sample.Until(() => model.Other?.Config is not null);
        var mine = model.History;
        List<(bool InUse, int Count)> seen = [];
        model.Changed += () => seen.Add((model.InUse, model.History.Count));
        Assert.True(await model.Use("测试"));
        Assert.Equal(mine, model.History, (a, b) => a.Generation == b.Generation && a.Profile == b.Profile);
        Assert.Equal([true, false, false, false], model.History.Select(model.IsNow));
        Assert.All(seen, s => Assert.Equal(4, s.Count));
        // A temporary change runs, but the file is what it was.
        ulong runs = sample.Store.Info!.Generation;
        await sample.Store.Connection.Call(Methods.OverlayAdd, new NewOverlay { Patch = """[{"op":"set","section":"final","value":"direct"}]""", Note = "x", ExpiresInMs = 60_000 });
        await Sample.Next(done => model.Changed += done, model.Load);
        Assert.True(sample.Store.Info.Generation > runs || model.View!.Generation > runs);
        Assert.Equal(mine.Select(e => e.Generation), model.History.Select(e => e.Generation));
        model.Look("日常");
        await Sample.Until(() => model.Other?.Config is not null);
        Assert.Equal(daily.Select(e => e.Generation), model.History.Select(e => e.Generation));
    }

    /// <summary>The one in use goes back to a version of its own; a number something else ran under means that version still.</summary>
    [Fact]
    public async Task GoesBackInTheOneInUse()
    {
        var (sample, model) = await Opened();
        var wanted = model.History[1];
        var then = await model.Version(wanted.Generation);
        Assert.Equal("tokyo1.example.com:443", DeviceShape.Text(DeviceShape.List(then!.Config, "nodes").First(n => DeviceShape.Text(n, "name") == "tokyo-naive"), "server"));
        await model.Rollback(wanted.Generation);
        await Sample.Until(() => model.History.Count == 5);
        Assert.Equal((HistorySource.Rollback, true, true, "日常"), (model.History[0].Source, model.IsNow(model.History[0]), model.InUse, model.Current));
        Assert.Equal(then.File.Text, model.Text);
        Assert.Null(sample.Store.ActionError);
    }

    /// <summary>One nothing was changed in has no versions; what a provider supplies gets some once it is the user's own.</summary>
    [Fact]
    public async Task AProvidersConfigurationGoesBackToTheProvider()
    {
        var (sample, model) = await Opened();
        model.Look("机场A");
        await Sample.Until(() => model.Other?.Config is not null);
        Assert.Empty(model.History);
        Assert.NotNull(model.Managed);
        await model.Customize();
        await Sample.Until(() => model.History.Count == 2 && model.Managed is null);
        await model.Rollback(model.History[1].Generation);
        await Sample.Until(() => model.History.Count == 3 && model.Managed is not null);
        Assert.Null(sample.Store.ActionError);
    }

    /// <summary>An older kernel returns runtime history without profile names, or rejects the parameter.</summary>
    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task AnOlderKernelHasNoVersionsOfAnother(bool answers)
    {
        var sample = await Sample.Open();
        var store = new KernelStore(new Older(sample.Kernel, answers));
        await store.Refresh();
        var model = new ConfigModel(store);
        await Sample.Next(done => model.Changed += done, model.Load);
        Assert.Empty(model.History);
        model.Look("测试");
        await Sample.Until(() => model.Other?.Config is not null);
        Assert.Empty(model.History);
        Assert.Null(store.ActionError);
    }

    private sealed class Older(SampleKernel kernel, bool answers) : IKernelConnection
    {
        public IAsyncEnumerable<KernelSignal> Signals => kernel.Signals;
        public void Start() { }
        public void Stop() { }
        public void Subscribe(IReadOnlySet<EventKind> kinds) { }
        public async Task<R> Call<P, R>(RpcMethod<P, R> method, P parameters, TimeSpan? timeout = null, CancellationToken cancel = default)
        {
            if (parameters is not ProfileQuery { Profile: not null } || method.Name != Methods.ConfigHistory.Name)
                return await kernel.Call(method, parameters, timeout, cancel);
            if (!answers) throw new RpcException(ErrorCode.InvalidParams, "unknown field `profile`");
            var history = await kernel.Call(Methods.ConfigHistory, new ProfileQuery(), timeout, cancel);
            return (R)(object)history.Select(e => e with { Profile = null }).ToArray();
        }
    }

    /// <summary>Stopped, a configuration that is not in use reads as well as it does while the kernel runs.</summary>
    [Fact]
    public async Task LooksAtAnotherWhileStopped()
    {
        var (sample, model) = await Opened();
        Assert.True(await sample.Store.SetRunning(false));
        Assert.Equal(RunState.Stopped, sample.Store.State);
        model.Look("机场A");
        await Sample.Until(() => model.Other?.Config is not null);
        Assert.Equal(("机场A", null), (model.Shown, model.Unread));
        Assert.Contains(ConfigContents.Of(model.Config!.Value, model.Store.Catalog, model.Brought), c => c.Part == ConfigPart.Rules && c.Count > 0);
        Assert.NotNull(model.Text);
    }

    [Fact]
    public async Task SaysWhyAnotherCannotBeRead()
    {
        var (sample, model) = await Opened();
        sample.Refuses = p => p is ProfileName { Name: "测试" } ? "disk" : null;
        model.Look("测试");
        await Sample.Until(() => model.Unread is not null);
        // It stays the one shown, and is read once more on request.
        Assert.Equal(("测试", "disk", null), (model.Shown, model.Unread, model.LookedText));
        Assert.Null(sample.Store.ActionError);
        sample.Refuses = p => p is ConfigQuery { Profile: "测试" } ? "line 3" : null;
        model.Again();
        await Sample.Until(() => model.LookedText is not null);
        // Its text can still be shown, and put right.
        Assert.Equal("line 3", model.Unread);
        sample.Refuses = _ => null;
        model.Load();
        await Sample.Until(() => model.Unread is null);
        Assert.NotNull(model.Other?.Config);
        sample.Refuses = p => p is ProfileName ? "disk" : null;
        model.Look("机场A");
        await Sample.Until(() => model.Unread == "disk");
        model.ShowCurrent();
        await Sample.Until(() => model.InUse && model.Unread is null && model.Config is not null);
    }

    [Fact]
    public async Task ADeletedSubscriptionIsNotShownAnyMore()
    {
        var (sample, model) = await Opened();
        await Sample.Until(() => model.Sources.Count == 1);
        string name = model.Sources[0].Name;
        var session = new EditSession(new(sample.Store), () => Removal.Of(sample.Store, "subscriptions", name), () => null, pause: TimeSpan.Zero);
        Assert.True(await session.Save(), session.Error);
        model.Load();
        await Sample.Until(() => model.Sources.Count == 0);
    }

    [Fact]
    public async Task CountsAndUpdatesTheNodesOfItsSubscriptions()
    {
        var (sample, model) = await Opened();
        await Sample.Until(() => model.Sources.Count > 0);
        int own = DeviceShape.List(model.Config, "nodes").Count(n => model.Store.Catalog.RoleOf(DeviceShape.Text(n, "type") ?? "") == Role.Node);
        Assert.Equal(own + 5, ConfigContents.Of(model.Config!.Value, model.Store.Catalog, model.Brought).Single(c => c.Part == ConfigPart.Nodes).Count);
        string name = model.Sources[0].Name;
        var update = model.UpdateSource(name);
        Assert.True(model.IsUpdating(name));
        await update;
        Assert.Equal([name], sample.Asked.OfType<SubscriptionUpdate>().Select(u => u.Name));
        Assert.Equal((false, "刚刚更新"), (model.IsUpdating(name), model.Sources[0].Updated(Clock.Now)));
    }

    [Fact]
    public async Task FollowsAnAddressAtOnceAndSwitchesToIt()
    {
        var sample = await Sample.Open();
        var model = new ImportModel(sample.Store);
        await model.Read("https://sub.example.net/clash?token=1");
        // What it is called, and that it keeps following, are not asked about.
        Assert.Equal((true, null, null), (model.Kept, model.Result, model.Error));
        // It took the place of another, which can be used again.
        Assert.Equal(("已导入，正在用「示例机场」", "日常"), (model.Said, model.Replaced));
        var view = await sample.Store.Connection.Call(Methods.ConfigGet);
        Assert.Equal(("示例机场", "https://sub.example.net/clash?token=1"), (view.File.Profile, view.File.Config.GetProperty("managed").GetProperty("url").GetString()));
        var list = await sample.Store.Connection.Call(Methods.ProfileList);
        Assert.Equal(("示例机场", 4), (list.Single(p => p.Current).Name, list.Count));
    }

    [Fact]
    public async Task AnAddressThatIsThereAlreadyIsUpdatedAndSaid()
    {
        var sample = await Sample.Open();
        const string url = "https://sub.example.net/clash?token=1";
        var first = new ImportModel(sample.Store);
        await first.Read(url);
        Assert.Equal("已导入，正在用「示例机场」", first.Said);
        int count = (await sample.Store.Connection.Call(Methods.ProfileList)).Count;
        var again = new ImportModel(sample.Store);
        await again.Read(url);
        Assert.Equal((true, null, "已有「示例机场」，更新好了"), (again.Kept, again.Error, again.Said));
        Assert.Equal(count, (await sample.Store.Connection.Call(Methods.ProfileList)).Count);
    }

    [Fact]
    public async Task ACustomConfigurationFollowsItsProviderAgain()
    {
        var sample = await Sample.Open();
        await new ImportModel(sample.Store).Read("https://sub.example.net/clash?token=1");
        var model = new ConfigModel(sample.Store);
        model.Open();
        await Sample.Until(() => model.Managed is not null);
        Assert.False(model.CanFollowAgain);
        await model.Customize();
        await Sample.Until(() => model.CanFollowAgain);
        await model.FollowAgain();
        Assert.Null(sample.Store.ActionError);
        await Sample.Until(() => !model.CanFollowAgain && model.Managed is not null);
        var view = await sample.Store.Connection.Call(Methods.ConfigGet);
        Assert.Equal("https://sub.example.net/clash?token=1", view.File.Config.GetProperty("managed").GetProperty("url").GetString());
        // One that never had a provider has none to go back to.
        await model.Use("日常");
        await Sample.Until(() => model.Current == "日常" && !model.Busy);
        Assert.False(model.CanFollowAgain);
        model.Close();
    }

    [Fact]
    public async Task ShowsWhatATextLosesBeforeItIsKept()
    {
        var sample = await Sample.Open();
        var model = new ImportModel(sample.Store);
        await model.Read("proxies: []", "my.yaml");
        var found = model.Result!;
        Assert.Equal((false, "my.yaml", 3, false), (found.Joins, found.Name, found.Left.Count, model.Kept));
        Assert.Contains(found.Left, l => l == ("SRC-GEOIP,CN", "不能按来源地区匹配"));
        await model.KeepProfile();
        Assert.Equal((true, null), (model.Kept, model.Error));
        var view = await sample.Store.Connection.Call(Methods.ConfigGet);
        Assert.Equal("my.yaml", view.File.Profile);
        Assert.False(view.File.Config.TryGetProperty("managed", out _));
        Assert.True(view.File.Config.TryGetProperty("endpoints", out _));
    }

    [Fact]
    public async Task AsksBeforeNodesGoIntoAProvidersConfiguration()
    {
        var sample = await Sample.Open(SampleKernel.Managed);
        var model = new ImportModel(sample.Store);
        await model.Read("ss://YWVzLTEyOC1nY206eA==@192.0.2.1:8388#mine");
        // The sample's importer takes any text for a configuration.
        if (model.Result is not { Joins: true }) return;
        await model.KeepNodes(model.Groups[0]);
        Assert.Equal((false, true), (model.Kept, model.Question is not null));
        model.Decline();
        Assert.Null(model.Question);
        await model.KeepNodes(model.Groups[0]);
        await model.KeepNodes(model.Groups[0], agreed: true);
        Assert.Equal((true, null), (model.Kept, model.Error));
    }

    // One that is not in use

    private static async Task<(Sample Sample, ConfigModel Model)> Looking(string name, string? scene = null)
    {
        var sample = await Sample.Open(scene);
        var model = new ConfigModel(sample.Store);
        await Sample.Next(done => model.Changed += done, model.Open);
        model.Look(name);
        await Sample.Until(() => model.Other is not null);
        return (sample, model);
    }

    [Fact]
    public async Task KeepsItsSubscriptionsAfterALookAtAnother()
    {
        var (_, model) = await Opened();
        await Sample.Until(() => model.Sources.Count > 0);
        model.Look("测试");
        await Sample.Until(() => model.Other is not null);
        model.Look("日常");
        // They come with it, and not a moment later.
        Assert.True(model is { InUse: true, Sources.Count: > 0 });
    }

    /// <summary>The nodes a subscription brought say what they speak, though nothing of them runs.</summary>
    [Fact]
    public async Task SaysWhatTheNodesOfASubscriptionSpeakWhereItIsNotInUse()
    {
        var sample = await Sample.Open();
        sample.Beyond = """
            "subscriptions": { "小舟云": [{ "name": "小舟云/香港 01", "protocol": "vless" }] },
            """;
        var other = new KernelStore("机场A", sample.Store);
        other.Watch();
        await Sample.Until(() => other.Config is not null && other.Runtime is not null);
        Assert.Equal("VLESS", other.TypeLabel("小舟云/香港 01"));
        other.Rest();
    }

    [Fact]
    public async Task ReadsAndChangesOneThatIsNotInUse()
    {
        var (sample, model) = await Looking("机场A");
        var other = model.Other!;
        Assert.Equal((false, "机场A", "https://sub.example.com"), (other.Runs, other.Profile, model.Managed?.Source));
        Assert.Equal(["节点选择", "自动选择", "流媒体"], other.Groups);
        Assert.Equal(("节点选择", 8, null), (other.Groups[0], other.Members("节点选择").Count, other.Selected("节点选择")));
        string before = (await sample.Store.Connection.Call(Methods.ConfigGet)).File.Text!;
        var desk = new EditDesk(other);
        Assert.True(desk.IsManaged);
        Assert.Contains("7 个节点", await desk.Consequence());

        await model.Customize();
        Assert.Null(sample.Store.ActionError);
        await Sample.Until(() => !new EditDesk(other).IsManaged);
        Assert.Equal((null, 7), (other.Provider, DeviceShape.List(other.Config!.File.Config, "nodes").Count()));
        // The one in use is as it was, and is still the one in use.
        var view = await sample.Store.Connection.Call(Methods.ConfigGet);
        Assert.Equal(("日常", before), (view.File.Profile, view.File.Text));
        // Back to following the provider.
        Assert.True(EditDesk.CanTakeBack(other, other.Config));
        await new EditDesk(other).TakeBack();
        Assert.True(new EditDesk(other).IsManaged);
        // And the same without this app knowing what it wrote.
        await model.Customize();
        await Sample.Until(() => model.CanFollowAgain);
        await model.FollowAgain();
        await Sample.Until(() => new EditDesk(other).IsManaged && !model.CanFollowAgain);
        Assert.Equal("日常", (await sample.Store.Connection.Call(Methods.ConfigGet)).File.Profile);
    }

    [Fact]
    public async Task KeepsWhatIsAboutTheOneInUseAwayFromAnother()
    {
        var (sample, model) = await Looking("机场A");
        var other = model.Other!;
        async Task<int> Refused(Func<Task> call) => (await Assert.ThrowsAsync<RpcException>(call)).Code;
        Assert.Equal(ErrorCode.Unsupported, await Refused(() => other.Connection.Call(Methods.SelectorSelect, new Selection { Group = "proxy", Member = "direct" })));
        Assert.Equal(ErrorCode.Unsupported, await Refused(() => other.Connection.Call(Methods.OutboundsTest, new LatencyTest { Outbounds = [] })));
        Assert.Equal(ErrorCode.Unsupported, await Refused(() => other.Connection.Call(Methods.StateGet)));
        Assert.Equal(ErrorCode.Unsupported, await Refused(() => other.Connection.Call(Methods.OverlayAdd, new NewOverlay { Actor = "x", Note = "x", Patch = "[]" })));
        Assert.Equal(ErrorCode.Unsupported, await Refused(() => other.Connection.Call(Methods.RoutePreview, new PlanRequest.Patch { PatchValue = "[]" })));
        // Selecting and testing do nothing there, whoever asks.
        await other.Select("节点选择", "香港 01");
        await other.Test();
        Assert.Null(other.ActionError);

        // Once it is in use, nothing goes out under its name any more.
        other.Watch();
        await sample.Store.Connection.Call(Methods.ProfileSwitch, new ProfileSelection { Name = "机场A" });
        sample.Tell(new Notice.ProfileListChanged { Generation = 1, Data = new Empty() });
        await Sample.Until(() => other.Ended is not null);
        Assert.Equal("「机场A」已在使用", other.Ended);
        Assert.Equal(ErrorCode.NotFound, await Refused(() => other.Connection.Call(Methods.ConfigGet)));
        other.Rest();
    }

    [Fact]
    public void SaysWhatGroupsHoldWithoutAKernelThatRunsThem()
    {
        var config = Json("""
            {"groups":[{"name":"all","members":[{"subscription":"feed"}]},{"name":"hk","type":"urltest","members":["a",{"subscription":"feed","include":"HK"}]}],
             "subscriptions":[{"name":"feed","type":"remote"},{"name":"quiet","type":"remote","create_group":false}]}
            """);
        var state = KernelStore.Still(config, new Dictionary<string, IReadOnlyList<SubscriptionNode>> { ["feed"] = [new() { Name = "feed/HK 1", Protocol = "http" }, new() { Name = "feed/JP 1", Protocol = "http" }] });
        Assert.Equal(["all", "hk", "feed"], state.Groups.Keys);
        Assert.Equal(["feed/HK 1", "feed/JP 1"], state.Groups["all"].Members);
        Assert.Equal(["a", "feed/HK 1"], state.Groups["hk"].Members);
        Assert.Equal((true, false), (state.Groups["all"].Manual, state.Groups["hk"].Manual));
    }

    private static HistoryEntry Entry(ulong generation, HistorySource source) => new() { Generation = generation, Source = source, AppliedAtMs = generation, Changes = JsonSerializer.Deserialize<HistoryChanges>("""{"items":[],"control_changed":false,"dns_rules_changed":false,"dns_settings_changed":false,"latency_test_changed":false,"route_rules_changed":false,"route_settings_changed":false,"rules_moved":false,"subscriptions_changed":false}""", Wire.Options)! };

    /// <summary>What a later generation took the place of is found under its number, and nothing is said of one that is gone.</summary>
    [Theory]
    [InlineData(4, HistorySource.Write, 5)]
    [InlineData(5, HistorySource.Device, 0)]
    [InlineData(7, HistorySource.Write, 7)]
    [InlineData(6, HistorySource.Takeover, 0)]
    [InlineData(2, HistorySource.Write, 0)]
    [InlineData(3, HistorySource.Write, 3)]
    [InlineData(8, HistorySource.Write, 0)]
    public void AGenerationIsFoundByWhatMadeIt(ulong generation, HistorySource source, ulong found) =>
        Assert.Equal(found, ConfigText.Made([Entry(3, HistorySource.Write), Entry(5, HistorySource.Write), Entry(7, HistorySource.HandBack)], generation, source)?.Generation ?? 0);

    /// <summary>The clock leads to the version it tells of, in the configuration it was made to.</summary>
    [Fact]
    public async Task AnEventLeadsToItsVersion()
    {
        var sample = await Sample.Open();
        var clock = new ActivityModel(sample.Store);
        async Task<ActivityEvent> Told(Func<ActivityEvent, bool> which)
        {
            clock.Load();
            ActivityEvent? told = null;
            await Sample.Until(() => (told = clock.Now.Recent.FirstOrDefault(which)) is not null);
            return told!;
        }
        Assert.True(await new EditDesk(sample.Store).Run(RulesModel.Remove(RuleOrigin.List(sample.Store.Config!)[0])));
        var wrote = await Told(e => e.Undoable);
        var made = await new Rerouting(sample.Store).Send("ycombinator.com", [], "direct");
        var held = await Told(e => e.Overlay == made!.Id);
        static VersionAim Aim(ActivityEvent e) => Assert.IsType<VersionAim>(Assert.IsType<ActivityPlace.At>(e.Place) is { Page: PageKind.Config, Target: var aim } ? aim : null);
        var model = new ConfigModel(sample.Store);
        model.Open();
        model.Seek(Aim(wrote));
        await Sample.Until(() => model.Sought is not null && model.History.Count > 0);
        Assert.Equal((wrote.Text, true, model.History.Count), (ConfigText.Version(model.Sought!).Title, model.IsNow(model.Sought!), model.Versions.Count));
        // A temporary change was never in the file: it stands among the versions, and nothing goes back to it.
        model.Seek(Aim(held));
        await Sample.Until(() => model.Sought is { Source: HistorySource.OverlayAdded });
        Assert.Equal((model.Sought, false, model.History.Count + 1), (model.Versions[0], model.History.Contains(model.Sought!), model.Versions.Count));
        // Another one looked at has nothing marked.
        model.Look("other");
        Assert.Equal((null, false), (model.Sought, model.Seeking));
    }
}
