using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

public sealed class SettingsTests
{
    private static JsonElement Merge(string device, Dictionary<string, JsonElement> changes)
    {
        var o = JsonSerializer.Deserialize<Dictionary<string, JsonElement>>(device)!;
        foreach (var (k, v) in changes) o[k] = v;
        return JsonSerializer.SerializeToElement(o);
    }

    [Fact]
    public void EveryNoticeHasOneSwitch() =>
        Assert.Equal(Enum.GetValues<NoticeTopic>(), [.. NoticeTopics.NeedsYou, NoticeTopic.TellsWhy, .. NoticeTopics.Messages]);

    [Fact]
    public void ThePanelKeepsWhatItDoesNotChange()
    {
        const string device = """{"control":{"users":["a"],"accounts":[{"username":"x","password_hash":"h","level":"read_only","note":1}],"http":{"listen":"0.0.0.0","listen_port":9091,"tls":{"cert":"c"}}},"proxy":{"port":7488}}""";
        var json = ConfigText.Parse(device)!.Value;
        Assert.Equal(new DeviceShape.PanelAddress("0.0.0.0", 9091), DeviceShape.Panel(json));
        var moved = Merge(device, DeviceShape.TogglePanel(null, json, 9092, DeviceShape.Loopback)).GetProperty("control");
        Assert.Equal(9092, moved.GetProperty("http").GetProperty("listen_port").GetInt32());
        Assert.Equal("c", moved.GetProperty("http").GetProperty("tls").GetProperty("cert").GetString());
        var closed = Merge(device, DeviceShape.TogglePanel(false, json));
        Assert.Null(DeviceShape.Panel(closed));
        Assert.Equal([new("x", "read_only")], DeviceShape.Accounts(closed));
        Assert.Equal("a", closed.GetProperty("control").GetProperty("users")[0].GetString());

        var two = Merge(device, DeviceShape.AddAccount("y", "$argon2", "destructive", json));
        Assert.Equal(["x", "y"], DeviceShape.Accounts(two).Select(a => a.Name));
        var raised = Merge(two.GetRawText(), DeviceShape.SetLevel("x", "modify_state", two));
        Assert.Equal(["modify_state", "destructive"], DeviceShape.Accounts(raised).Select(a => a.Level));
        Assert.Equal(1, raised.GetProperty("control").GetProperty("accounts")[0].GetProperty("note").GetInt32());
        Assert.Equal(["y"], DeviceShape.Accounts(Merge(two.GetRawText(), DeviceShape.RemoveAccount("x", two))).Select(a => a.Name));
        var reopened = Merge(closed.GetRawText(), DeviceShape.TogglePanel(true, closed));
        Assert.Equal(DeviceShape.Panel(json), DeviceShape.Panel(reopened));
        Assert.Equal("c", reopened.GetProperty("control").GetProperty("http").GetProperty("tls").GetProperty("cert").GetString());
        var bare = ConfigText.Parse("""{"control":{"http":{"listen_port":1}}}""")!.Value;
        var off = DeviceShape.TogglePanel(false, bare)["control"].GetProperty("http");
        Assert.False(off.GetProperty("enabled").GetBoolean());
        Assert.Equal(1, off.GetProperty("listen_port").GetInt32());
    }

    [Theory]
    [InlineData("a.b_c-d@e", true)]
    [InlineData("", false)]
    [InlineData("名", false)]
    [InlineData("a b", false)]
    public void ChecksUserNames(string name, bool good) => Assert.Equal(good, DeviceShape.ValidUser(name));

    [Fact]
    public async Task BothSwitchesReuseTheNamedProxy()
    {
        var empty = ConfigText.Parse("{}")!.Value;
        Assert.Equal(7488, DeviceShape.ProxyPortOf(Merge("{}", DeviceShape.ToggleProxy(true, empty))));
        var sample = await Sample.Open();
        var store = sample.Store;
        Assert.True(await store.SetDevice(d => DeviceShape.ToggleProxy(null, d, 8181)));
        Assert.True(await store.SetDevice(d => DeviceShape.ToggleProxy(false, d)));
        var off = store.Device!.Settings;
        Assert.Null(DeviceShape.ProxyPortOf(off));
        Assert.Empty(DeviceShape.ProxyInbounds(off));
        var on = Merge(off.GetRawText(), DeviceShape.ToggleProxy(true, off));
        Assert.Equal(8181, DeviceShape.ProxyPortOf(on));
        Assert.Equal(["mixed-in"], DeviceShape.ProxyInbounds(on));
        await store.SetSystemProxy(true);
        Assert.Equal(8181, DeviceShape.ProxyPortOf(store.Device!.Settings));
        Assert.Equal("mixed-in", store.Capture!.Desired.Inbound);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task LeavingAndSwitchingOffConsumeEachDraftOnce(bool panel)
    {
        var store = (await Sample.Open()).Store;
        var editor = panel ? store.PanelPort : store.ProxyPort;
        int? Port() => panel ? DeviceShape.Panel(store.Device!.Settings)?.Port : DeviceShape.ProxyPortOf(store.Device!.Settings);
        if (panel) await editor.Finish(true);
        editor.Draft = "8130";
        await editor.Finish();
        Assert.Equal(8130, Port());
        var before = store.Device!.Generation;
        editor.Draft = "8131";
        var closing = editor.Finish(false);
        await editor.Finish();
        await closing;
        Assert.Null(Port());
        Assert.Equal(before + 1, store.Device!.Generation);
        await editor.Finish(true);
        editor.Draft = "65536";
        await editor.Finish();
        Assert.Null(editor.Draft);
        Assert.Equal(8131, Port());
    }

    [Fact]
    public async Task TheSampleOpensItsPanel()
    {
        var sample = await Sample.Open();
        Assert.True(await sample.Store.SetDevice(d => DeviceShape.TogglePanel(true, d)));
        Assert.Equal(7489, DeviceShape.Panel(sample.Store.Device!.Settings)!.Port);
    }

    [Fact]
    public async Task NotifiesOnceByTopic()
    {
        var sample = await Sample.Open();
        var posted = new List<PostedNotice>();
        var off = new HashSet<NoticeTopic> { NoticeTopic.TellsWhy };
        var withdrawn = new List<string>();
        _ = new Notifier(sample.Store, t => !off.Contains(t), posted.Add, withdrawn.Add);
        var item = sample.Store.Attention.OfType<AttentionItem.NodeDown>().First();
        void Raise(AttentionItem i) => sample.Tell(new Notice.AttentionRaised { Generation = 1, Data = i });

        Raise(item);
        Raise(item);
        var one = Assert.Single(posted);
        Assert.Equal(ConclusionObjectKind.Group, one.Aim.About?.Kind);
        Assert.NotEqual("", one.Title);
        Assert.True(one.Banner);
        Raise(item with { SinceMs = item.SinceMs + 1, Quiet = true });
        Assert.Single(posted);
        // Again after it ended.
        sample.Tell(new Notice.AttentionResolved { Generation = 1, Data = new AttentionResolution.NodeDown { Key = item.Key, SinceMs = item.SinceMs, Ended = default, EndedMs = item.SinceMs + 1, Text = item.Text, Data = item.Data } });
        Assert.Equal([item.Key], withdrawn);
        Raise(item);
        Assert.Equal(2, posted.Count);
        off.Add(NoticeTopic.Nodes);
        Raise(item with { SinceMs = item.SinceMs + 5 });
        Assert.Equal(2, posted.Count);
    }

    /// <summary>What needs the user has a sound; what tells why has none, and a login page Windows opens itself is not told of.</summary>
    [Fact]
    public async Task HasASoundForWhatNeedsTheUser()
    {
        var sample = await Sample.Open();
        var posted = new List<PostedNotice>();
        _ = new Notifier(sample.Store, _ => true, posted.Add, _ => { });
        void Raise(string kind, string level, string data) => sample.Tell(new Notice.AttentionRaised { Generation = 1, Data = JsonSerializer.Deserialize<AttentionItem>(
            $$"""{"kind":"{{kind}}","key":"{{kind}}","level":"heads_up","conclusion_level":"{{level}}","since_ms":1,"updated_ms":1,"text":"conclusion.{{kind}}","data":{{data}}}""", Wire.Options)! });
        Raise("subscription_expiring", "needs_you", """{"subscription":"airport","expire_ms":1797733260000}""");
        Raise("local_network_slow", "tells_why", """{"network":"home","states":["slower"]}""");
        Raise("captive_portal", "needs_you", """{"network":"cafe","portal":"http://login.example.com/"}""");
        Assert.Equal([("subscription_expiring", true), ("local_network_slow", false)], posted.Select(n => (n.Id, n.Sound)));
        Assert.All(posted, n => Assert.True(n.News && !n.Banner));
        Assert.All(Notifier.Sample(sample.Store).Where(n => n.Aim.Change is not null), n => Assert.False(n.Sound));
    }

    [Fact]
    public async Task ARunOfFilesUpdatesOneSilentNoticePerEndpoint()
    {
        var sample = await Sample.Open();
        var posted = new List<PostedNotice>();
        bool on = false;
        _ = new Notifier(sample.Store, topic => on && topic == NoticeTopic.Taildrop, posted.Add, _ => { });
        void File(string peer, string endpoint = "ts") => sample.Tell(new Notice.TaildropReceived
        {
            Generation = 1, Data = new() { Filename = "报告.pdf", From = peer, Size = 400, Name = endpoint },
        });

        File("phone");
        Assert.Empty(posted);
        on = true;
        File("phone.example.ts.net");
        File("phone");
        File("tablet");
        File("tablet", "other");
        Assert.Equal(["收到来自 phone 的文件", "收到来自 phone 的 2 个文件", "收到 3 个文件", "收到来自 tablet 的文件"], posted.Select(n => n.Title));
        Assert.Equal("报告.pdf 等 · 800 B", posted[1].Body);
        Assert.Equal([true, false, false, true], posted.Select(n => n.News));
        Assert.All(posted, n => Assert.False(n.Sound));
        Assert.Single(posted.Take(3).Select(n => n.Id).Distinct());
        Assert.NotEqual(posted[0].Id, posted[3].Id);
        var aim = NoticeAim.Read(posted[3].Aim.Write());
        Assert.Equal((ConclusionObjectKind.Endpoint, "other", null), (aim.About!.Kind, aim.About.Name, aim.Unwanted));
    }

    private static SubscriptionStatus Ends(string name, ulong at, ulong? ahead) => new()
    {
        Name = name, Nodes = 1, Skipped = [], Type = default, ExpiringMs = ahead, Userinfo = new() { Expire = at / 1000 },
    };

    private const ulong Day = 86_400_000;

    /// <summary>Windows tells of an expiry when it is near and when it has passed, as the kernel would.</summary>
    [Fact]
    public void RemindsOfTheExpiriesAhead()
    {
        // Noon UTC on 14 December 2026.
        const ulong end = 1_797_249_600_000;
        var plan = Reminders.Of([Ends("机场A", end, 3 * Day)], null, end - 10 * Day);
        Assert.Equal([("subscription_expiring:机场A", end - 3 * Day), ("subscription_expired:机场A", end)], plan.Select(r => (r.Notice.Id, r.AtMs)));
        Assert.All(plan, r => Assert.Equal((true, "机场A"), (r.Notice.Sound, r.Notice.Aim.About?.Name)));
        Assert.Contains("快到期", plan[0].Notice.Title);
        // Near already, which the kernel told of; passed; never, and a date nobody can hold.
        Assert.Equal([end], Reminders.Of([Ends("a", end, 3 * Day)], null, end - Day).Select(r => r.AtMs));
        Assert.Empty(Reminders.Of([Ends("a", end, 3 * Day)], null, end));
        Assert.Empty(Reminders.Of([Ends("a", 0, 3 * Day), Ends("b", ulong.MaxValue, 3 * Day)], null, 1));
    }

    /// <summary>The provider a whole configuration follows ends as a subscription in it does, and the click leads to where it is.</summary>
    [Fact]
    public void RemindsOfTheProviderAConfigurationFollows()
    {
        const ulong end = 1_797_249_600_000;
        ManagedStatus Follows(string? name, ulong? at) => new() { Source = "https://sub.example.com", Name = name, ExpiringMs = 3 * Day, Userinfo = new() { Expire = at / 1000 } };
        var plan = Reminders.Of([Ends("机场B", end + Day, null)], Follows("机场A", end), end - 10 * Day);
        Assert.Equal(
            [("subscription_expired:机场B", end + Day, false), ("subscription_expiring:机场A", end - 3 * Day, true), ("subscription_expired:机场A", end, true)],
            plan.Select(r => (r.Notice.Id, r.AtMs, NoticeAim.Read(r.Notice.Aim.Write()).Managed)));
        // The kernel tells of the subscription of two with one name.
        Assert.Equal([false], Reminders.Of([Ends("机场A", end + Day, null)], Follows("机场A", end), end - 10 * Day).Select(r => r.Notice.Aim.Managed));
        Assert.Empty(Reminders.Of([], Follows("机场A", null), end - 10 * Day));
        Assert.Empty(Reminders.Of([], Follows(null, end), end - 10 * Day));
        // Asked again just before the next, and once a day.
        Assert.Equal(TimeSpan.FromDays(1), Reminders.Again(plan, end - 10 * Day));
        Assert.Equal(TimeSpan.FromMinutes(59.5), Reminders.Again(plan, end - 3 * Day - Day / 24));
        Assert.Equal(TimeSpan.FromDays(1), Reminders.Again(plan, end - 3 * Day));
        Assert.Null(Reminders.Again(plan, end + Day));
    }

    /// <summary>Removing the app takes its reminders from Windows and can leave what the app remembers: installed again, it has them scheduled anew.</summary>
    [Fact]
    public async Task SchedulesTheProvidersExpiryAgainOnceInstalledAgain()
    {
        var sample = await Sample.Open(SampleKernel.Managed);
        var kept = new Dictionary<string, ReminderTime>();
        async Task<IReadOnlyList<Reminder>> Installed()
        {
            var scheduled = new List<IReadOnlyList<Reminder>>();
            var notifier = new Notifier(sample.Store, _ => true, _ => { }, _ => { }) { Reminders = new(kept, scheduled.Add) };
            await notifier.Remind();
            await notifier.Remind();
            return Assert.Single(scheduled);
        }
        var first = await Installed();
        Assert.Equal(2, first.Count(r => r.Notice.Aim.Managed));
        Assert.Equal(first.Select(r => (r.Notice.Id, r.AtMs)), (await Installed()).Select(r => (r.Notice.Id, r.AtMs)));
    }

    [Fact]
    public async Task DoesNotTellAgainWhatWindowsReminded()
    {
        var sample = await Sample.Open();
        var kept = new Dictionary<string, ReminderTime>();
        var scheduled = new List<IReadOnlyList<Reminder>>();
        var reminders = new Reminders(kept, scheduled.Add);
        ulong now = Clock.Now, end = now / 1000 * 1000 + 2 * Day;
        reminders.Plan(Reminders.Of([Ends("airport", end, Day)], null, now), now);
        reminders.Plan(Reminders.Of([Ends("airport", end, Day)], null, now), now);
        Assert.Equal(2, Assert.Single(scheduled).Count);
        AttentionItem Near(ulong expiry) => new AttentionItem.SubscriptionExpiring
        {
            Key = "subscription_expiring:airport", Text = "conclusion.subscription_expiring", Level = AttentionLevel.NeedsAction, ConclusionLevel = ConclusionLevel.NeedsYou,
            SinceMs = now, UpdatedMs = now, Data = new() { ExpireMs = expiry, Subscription = "airport" },
        };
        Assert.False(reminders.Told(Near(end), now));
        Assert.True(reminders.Told(Near(end), end - Day));
        Assert.False(reminders.Told(Near(end + Day), end - Day));
        // It came; what is ahead is scheduled anew once it changes, and what came stays told.
        reminders.Plan(Reminders.Of([Ends("airport", end, Day)], null, end - Day), end - Day);
        Assert.Single(scheduled);
        reminders.Plan([], end - Day);
        Assert.Empty(scheduled[^1]);
        Assert.True(reminders.Told(Near(end), end - Day));
        // Removed and installed again, Windows has none of them left though the app remembers.
        reminders.Plan(Reminders.Of([Ends("airport", end, Day)], null, now), now);
        var again = new List<IReadOnlyList<Reminder>>();
        reminders = new(kept, again.Add);
        reminders.Plan(Reminders.Of([Ends("airport", end, Day)], null, now), now);
        reminders.Plan(Reminders.Of([Ends("airport", end, Day)], null, now), now);
        Assert.Equal(2, Assert.Single(again).Count);

        // The kernel's item then takes the place of the reminder, if that is still there.
        kept["subscription_expiring:airport"] = new(now - 60_000, end);
        var posted = new List<PostedNotice>();
        _ = new Notifier(sample.Store, _ => true, posted.Add, _ => { }) { Reminders = reminders };
        sample.Tell(new Notice.AttentionRaised { Generation = 1, Data = Near(end) });
        Assert.Equal([(false, false)], posted.Select(n => (n.News, n.Sound)));
    }

    /// <summary>Left with traffic still going through it, the proxy is said to go on, with a way to stop it.</summary>
    [Fact]
    public async Task SaysThatTheProxyGoesOnWithoutTheApp()
    {
        var sample = await Sample.Open();
        await sample.Store.SetCapture(true, false);
        var said = Notifier.StillRunning(sample.Store)!;
        Assert.Equal(("代理还在运行", "", false, "停止"), (said.Title, said.Body, said.Sound, said.Aim.Label));
        // The button is pressed in an app that starts for it.
        Assert.True(NoticeAim.Read(said.Aim.Write()).Stop);
        Assert.True(await sample.Store.Opened(TimeSpan.Zero));
        Assert.True(await sample.Store.SetRunning(false));
        Assert.Null(Notifier.StillRunning(sample.Store));
        Assert.True(await sample.Store.SetRunning(true));
        await sample.Store.SetCapture(false, true);
        Assert.NotNull(Notifier.StillRunning(sample.Store));
        await sample.Store.SetCapture(false, false);
        Assert.Null(Notifier.StillRunning(sample.Store));
    }

    [Fact]
    public async Task SaysTheKernelIsGoneOnlyWhenItStaysGone()
    {
        var sample = await Sample.Open();
        var posted = new List<PostedNotice>();
        _ = new Notifier(sample.Store, _ => true, n => { lock (posted) posted.Add(n); }, _ => { }) { Grace = TimeSpan.FromMilliseconds(200) };
        void Status(ConnectionStatus s) => sample.Store.Handle(new KernelSignal.Status(s));
        Status(new ConnectionStatus.Open());
        Status(new ConnectionStatus.Retrying("gone"));
        Status(new ConnectionStatus.Open());
        await Task.Delay(400);
        Assert.DoesNotContain(posted, n => n.Id == "disconnected");
        Status(new ConnectionStatus.Retrying("连接已断开"));
        // It is tried again meanwhile, and what the last try says is how things are.
        Status(new ConnectionStatus.Connecting());
        Status(new ConnectionStatus.Retrying(ConnectionStatus.Absent));
        Status(new ConnectionStatus.Connecting());
        await Sample.Until(() => { lock (posted) return posted.Count(n => n.Id == "disconnected") == 1; });
        Assert.Equal(("Rivulet 已断开", "Rivulet 已断开"), (posted.Single(n => n.Id == "disconnected").Title, NoticeTopics.Title(NoticeTopic.Disconnect)));
        Assert.Equal(ConnectionStatus.Absent, posted.Single(n => n.Id == "disconnected").Body);
    }

    /// <summary>Asleep nothing could connect: the kernel has its time again.</summary>
    [Fact]
    public async Task WaitsAgainForTheKernelAfterASleep()
    {
        var sample = await Sample.Open();
        var posted = new List<PostedNotice>();
        var notifier = new Notifier(sample.Store, _ => true, n => { lock (posted) posted.Add(n); }, _ => { }) { Grace = TimeSpan.FromMilliseconds(400) };
        sample.Store.Handle(new KernelSignal.Status(new ConnectionStatus.Retrying("gone")));
        await Task.Delay(250);
        notifier.Woke();
        await Task.Delay(250);
        Assert.Empty(posted);
        await Task.Delay(500);
        Assert.Single(posted);
        notifier.Woke();
        await Task.Delay(600);
        Assert.Single(posted);
    }

    [Fact]
    public async Task BringsWhatItToldUpToDateAndTakesBackWhatTheKernelNoLongerHolds()
    {
        var sample = await Sample.Open();
        var (posted, withdrawn) = (new List<PostedNotice>(), new List<string>());
        _ = new Notifier(sample.Store, _ => true, posted.Add, withdrawn.Add);
        var item = sample.Store.Attention.OfType<AttentionItem.NodeDown>().First();
        // Never told: a newer reading says nothing.
        sample.Tell(new Notice.AttentionUpdated { Generation = 1, Data = item });
        Assert.Empty(posted);
        sample.Tell(new Notice.AttentionRaised { Generation = 1, Data = item });
        sample.Tell(new Notice.AttentionUpdated { Generation = 1, Data = item with { Data = item.Data with { Failures = 9 } } });
        Assert.Equal([(item.Key, true), (item.Key, false)], posted.Select(n => (n.Id, n.News)));
        Assert.Contains("9", posted[1].Body);
        var other = item with { Key = "node_down:gone" };
        sample.Tell(new Notice.AttentionRaised { Generation = 1, Data = other });
        // The connection was lost; the list read again has the one and not the other.
        await sample.Store.Refresh();
        Assert.Equal([other.Key], withdrawn);
    }

    [Fact]
    public async Task ALoginAskedForIsNotToldUntilTheEndpointHasRun()
    {
        var sample = await Sample.Open();
        var endpoints = new EndpointsModel(sample.Store);
        var posted = new List<PostedNotice>();
        _ = new Notifier(sample.Store, _ => true, posted.Add, _ => { }) { Known = i => i is AttentionItem.TailscaleNeedsLogin l && endpoints.LoginAsked(l.Data.Endpoint) };
        AttentionItem Item(string endpoint) => JsonSerializer.Deserialize<AttentionItem>($$"""{"kind":"tailscale_needs_login","key":"{{endpoint}}","level":"needs_action","conclusion_level":"needs_you","since_ms":1,"updated_ms":1,"text":"conclusion.tailscale_needs_login","buttons":["login"],"data":{"endpoint":"{{endpoint}}"} }""", Wire.Options)!;
        void Raise(string endpoint) => sample.Tell(new Notice.AttentionRaised { Generation = 1, Data = Item(endpoint) });
        string added = (await endpoints.AddTailscale())!;
        await endpoints.LogIn("ts");
        Raise(added);
        Raise("ts");
        Assert.Empty(posted);
        // It runs: the next time it needs a login is news.
        await endpoints.Refresh();
        Raise(added);
        Raise("ts");
        Assert.Equal(["ts"], posted.Select(n => n.Id));
    }

    [Theory]
    [InlineData("""{"kind":"rule_set_empty","key":"k","level":"needs_action","conclusion_level":"needs_you","since_ms":1,"updated_ms":1,"text":"conclusion.rule_set_empty","buttons":["open_rule_set"],"data":{"category":"timeout","rule_set":"ads"}}""", "查看规则集", ConclusionObjectKind.RuleSet, "ads", false)]
    [InlineData("""{"kind":"tailscale_needs_login","key":"k","level":"needs_action","conclusion_level":"needs_you","since_ms":1,"updated_ms":1,"text":"conclusion.tailscale_needs_login","buttons":["login"],"data":{"endpoint":"ts"}}""", "登录", ConclusionObjectKind.Endpoint, "ts", false)]
    [InlineData("""{"kind":"node_down","key":"k","level":"connectivity","conclusion_level":"needs_you","since_ms":1,"updated_ms":1,"text":"conclusion.node_down","buttons":["open_group"],"data":{"failures":4,"group":"proxy","outbound":"us","stage":"tls","window_ms":12000}}""", "换节点", ConclusionObjectKind.Group, "proxy", false)]
    [InlineData("""{"kind":"subscription_expired","key":"k","level":"connectivity","conclusion_level":"needs_you","since_ms":1,"updated_ms":1,"text":"conclusion.subscription_expired","buttons":["open_subscription"],"data":{"expire_ms":1,"subscription":"a","managed":true}}""", "查看订阅", ConclusionObjectKind.Subscription, "a", true)]
    [InlineData("""{"kind":"subscription_expired","key":"k","level":"connectivity","conclusion_level":"needs_you","since_ms":1,"updated_ms":1,"text":"conclusion.subscription_expired","buttons":["open_subscription"],"data":{"expire_ms":1,"subscription":"a"}}""", "查看订阅", ConclusionObjectKind.Subscription, "a", false)]
    public void CarriesWhereItsClickLeads(string json, string? label, ConclusionObjectKind kind, string name, bool managed)
    {
        var aim = NoticeAim.Read(Notifier.Say(JsonSerializer.Deserialize<AttentionItem>(json, Wire.Options)!, _ => null).Aim.Write());
        Assert.Equal((label, kind, name, managed), (aim.Label, aim.About!.Kind, aim.About.Name, aim.Managed));
        Assert.Equal(kind != ConclusionObjectKind.Endpoint, aim.Opens);
        Assert.Equal(kind == ConclusionObjectKind.Endpoint ? "ts" : null, aim.Unwanted);
        Assert.Equal(new NoticeAim(), NoticeAim.Read("not json"));
    }
}
