using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

[Collection("clock")]
public sealed class LinkTests
{
    private static JsonElement Json(string text) => ConfigText.Parse(text)!.Value;
    private static LinkedDevice Device(LinkState state, LinkPlatform platform = LinkPlatform.Ios, LinkRole role = LinkRole.Guest, string name = "iPhone", string id = "a") =>
        new() { Id = id, Name = name, Platform = platform, Role = role, State = state, PairedAtMs = 0, LastSeenMs = 1_000_000 };

    [Fact]
    public void SaysHowADeviceStands()
    {
        const ulong now = 1_000_000 + 3 * 60_000;
        Assert.Equal("已连接 · 局域网", DeviceLinks.State(Device(LinkState.Connected) with { Via = LinkPath.Lan }, now));
        Assert.Equal("3 分钟前连过", DeviceLinks.State(Device(LinkState.Idle), now));
        Assert.StartsWith("VPN", DeviceLinks.State(Device(LinkState.Stopped), now), StringComparison.Ordinal);
        // A computer has no VPN of its own to turn off.
        Assert.DoesNotContain("VPN", DeviceLinks.State(Device(LinkState.Stopped, LinkPlatform.Windows), now), StringComparison.Ordinal);
        Assert.Equal(DeviceLinks.Tone.Refused, DeviceLinks.ToneOf(LinkState.Removed));
    }

    [Fact]
    public void ListsADevicePairedBothWaysOnce()
    {
        var both = new[] { Device(LinkState.Idle), Device(LinkState.Connected, role: LinkRole.Host), Device(LinkState.Idle, id: "b") };
        var peers = LinkPeer.All(new() { Devices = both });
        Assert.Equal(["a", "b"], peers.Select(p => p.Id));
        Assert.Equal((both[0], both[1], both[1]), (peers[0].Guest, peers[0].Host, peers[0].Device));
        Assert.Null(peers[1].Host);
    }

    /// <summary>Who may look at whom does not read the same both ways.</summary>
    [Fact]
    public void TellsWhoMayLookAtWhom()
    {
        const ulong now = 1_000_000 + 3 * 60_000;
        var device = Device(LinkState.Connected);
        Assert.Equal((null, null), (DeviceLinks.May(device, false, now), DeviceLinks.Lets(device)));
        var may = device with { Access = new() };
        Assert.Equal("允许接入", DeviceLinks.May(may, false, now));
        Assert.Equal("允许接入 · 最近查看 3 分钟前", DeviceLinks.May(may with { Access = new() { ViewedAtMs = 1_000_000 } }, false, now));
        Assert.Equal("允许接入 · 正在查看", DeviceLinks.May(may with { Access = new() { ViewedAtMs = 1_000_000 } }, true, now));
        Assert.Equal("允许接入和管理 · 正在查看", DeviceLinks.May(may with { Access = new() { Manage = true, ViewedAtMs = 1_000_000 } }, true, now));
        Assert.Equal("可以查看", DeviceLinks.Lets(device with { LetsLook = true }));
        Assert.Equal((null, null), (DeviceLinks.May(may with { State = LinkState.Removed }, true, now), DeviceLinks.Lets(device with { LetsLook = true, State = LinkState.Removed })));
    }

    [Fact]
    public async Task ASwitchShowsAtOnceAndGoesBackWhenRefused()
    {
        var sample = await Sample.Open();
        var store = sample.Store;
        const string id = "id-小米手机";
        LinkedDevice Now() => store.Links!.Devices.First(d => d.Id == id);
        var turning = store.LetLook(id, true);
        Assert.NotNull(Now().Access);
        await turning;
        Assert.NotNull(Now().Access);
        Assert.Null(store.LinkError);
        await store.LetFollow(id, false);
        Assert.NotEqual(true, Now().MayFollow);

        bool told = false;
        sample.Refuses = p =>
        {
            if (p is not LinkTarget) return null;
            told = Now().Access is null;
            return "no";
        };
        await store.LetLook(id, false);
        Assert.True(told);
        Assert.NotNull(Now().Access);
        Assert.Equal("关闭失败：no", store.LinkError);

        // Turned back before the kernel answered: the last one holds.
        bool once = true;
        sample.Refuses = p =>
        {
            if (p is LinkTarget && once)
            {
                once = false;
                _ = store.LetLook(id, true);
            }
            return null;
        };
        await store.LetLook(id, false);
        Assert.NotNull(Now().Access);
        Assert.Null(store.LinkError);
        await store.LoadLinks();
        Assert.NotNull(Now().Access);
    }

    /// <summary>What a command there allowed is not brought back by turning the switch off and on.</summary>
    [Fact]
    public async Task TurnedOnItOnlyLooks()
    {
        var sample = await Sample.Open(SampleKernel.Looked);
        var store = sample.Store;
        LinkedDevice Now() => store.Links!.Devices.First(d => d.Id == "id-study-mac");
        Assert.True(Now().Access!.Manage);
        var off = store.LetLook(Now().Id, false);
        Assert.Null(Now().Access);
        // Before the kernel answers, and after it.
        var on = store.LetLook(Now().Id, true);
        Assert.NotEqual(true, Now().Access!.Manage);
        await Task.WhenAll(off, on);
        Assert.NotEqual(true, Now().Access!.Manage);
    }

    /// <summary>A click leads to the device, and the button ends it.</summary>
    [Fact]
    public async Task TellsThatADeviceLooks()
    {
        var sample = await Sample.Open();
        var store = sample.Store;
        const string id = "id-iPhone";
        await store.LetLook(id, true);
        var (posted, withdrawn) = (new List<PostedNotice>(), new List<string>());
        _ = new Notifier(store, _ => true, posted.Add, withdrawn.Add);
        sample.Kernel.StartLooking(id);
        await store.Refresh();
        var item = store.Attention.OfType<AttentionItem.DeviceViewing>().Single();
        sample.Tell(new Notice.AttentionRaised { Generation = 1, Data = item with { SinceMs = item.SinceMs + 1 } });
        var one = Assert.Single(posted);
        Assert.Equal(("iPhone 正在查看这台设备", false, id, "不再允许"), (one.Title, one.Sound, one.Aim.Viewer, one.Aim.Label));
        Assert.Equal(one.Aim, NoticeAim.Read(one.Aim.Write()));
        Assert.True(store.Looks(id));
        // It waits for nothing.
        var activity = Activity.Of([], store.Attention, [], null, null, _ => null, Clock.Now);
        Assert.Equal([("正在查看这台设备", "iPhone · iOS App")], activity.Current.Where(a => a.Viewer == id).Select(a => (a.Text, a.Detail)));
        Assert.DoesNotContain(activity.Pending, a => a.Viewer is not null);
        await store.LetLook(id, false);
        sample.Tell(new Notice.AttentionResolved { Generation = 1, Data = new AttentionResolution.DeviceViewing { Key = item.Key, SinceMs = item.SinceMs, Ended = AttentionEnd.NotInUse, EndedMs = item.SinceMs + 1, Text = item.Text, Data = item.Data } });
        Assert.Equal([item.Key], withdrawn);
        Assert.False(store.Looks(id));
    }

    /// <summary>Once it stopped, nothing says any more that it looks, and what was told says so without telling again.</summary>
    [Fact]
    public async Task TellsThatADeviceLookedAMomentAgo()
    {
        var sample = await Sample.Open(SampleKernel.Looked);
        var store = sample.Store;
        var posted = new List<PostedNotice>();
        _ = new Notifier(store, _ => true, posted.Add, _ => { });
        var item = store.Attention.OfType<AttentionItem.DeviceViewing>().Single();
        string id = item.Data.Device;
        string May() => DeviceLinks.May(store.Links!.Devices.First(d => d.Id == id), store.Looks(id), Clock.Now)!;
        sample.Tell(new Notice.AttentionRaised { Generation = 1, Data = item });
        Assert.EndsWith("正在查看", May());
        var read = store.Links;
        sample.Tell(new Notice.AttentionUpdated { Generation = 1, Data = item with { Text = "conclusion.device_viewing/lately", Data = item.Data with { LookedMs = Clock.Now - 60_000 } } });
        Assert.Equal([("iPhone 正在查看这台设备", "", true), ("iPhone 刚才查看过这台设备", "", false)], posted.Select(p => (p.Title, p.Body, p.News)));
        Assert.False(store.Looks(id));
        // The row of the device says when it was instead, and that is read anew.
        Assert.Contains("最近查看", May());
        await Sample.Until(() => !ReferenceEquals(read, store.Links));
        var activity = Activity.Of([], store.Attention, [], null, null, _ => null, Clock.Now);
        Assert.Equal([("刚才查看过这台设备", "iPhone · iOS App", id)], activity.Current.Select(a => (a.Text, a.Detail, a.Viewer)));
        // One that does not name itself is told by its device alone.
        var plain = item with { Data = item.Data with { Viewer = null } };
        Assert.Equal("iPhone", Activity.Of([], [plain], [], null, null, _ => null, Clock.Now).Current.Single().Detail);
    }

    /// <summary>What to do about it differs by what the other device is, and the name is one word of the command.</summary>
    [Fact]
    public void SaysWhatToDoAboutARefusal()
    {
        static RpcException Refused(ReasonCode code, string args) => new(ErrorCode.Unreachable, "refused", code, JsonSerializer.Deserialize<Dictionary<string, JsonElement>>(args));
        var follow = Refused(ReasonCode.FollowNotAllowed, """{"device":"书房","here":"我的 PC"}""");
        Assert.Equal("书房 没有打开允许跟随\n" + TextTable.Fill(TextTable.Next["follow.not_allowed"], new Dictionary<string, string> { ["device"] = "书房", ["here_word"] = "'我的 PC'" }), ReasonText.Whole(follow));
        Assert.Contains("App", ReasonText.Next(Refused(ReasonCode.LinkAccessOff, """{"device":"iPhone","here":"PC","platform":"ios"}""")), StringComparison.Ordinal);
        Assert.Equal(TextTable.Fill(TextTable.Next["link.access_off"], new Dictionary<string, string> { ["device"] = "NAS", ["here_word"] = "PC" }), ReasonText.Next(Refused(ReasonCode.LinkAccessOff, """{"device":"NAS","here":"PC","platform":"linux"}""")));
        Assert.NotEqual(ReasonText.Next(Refused(ReasonCode.LinkRemoved, """{"device":"a","role":"host"}""")), ReasonText.Next(Refused(ReasonCode.LinkRemoved, """{"device":"a","role":"guest"}""")));
        Assert.Null(ReasonText.Next(Refused(ReasonCode.LinkCodeExpired, "{}")));
    }

    [Fact]
    public void ReadsACode()
    {
        const string code = "rivulet://pair?v=1&k=a&s=b&p=27843&a=192.0.2.10&n=%E4%B9%A6%E6%88%BF%E7%9A%84%20Mac";
        Assert.Equal(code, DeviceLinks.Code($"  {code}\r\n"));
        Assert.Equal("书房的 Mac", DeviceLinks.CodeDevice(code));
        Assert.Null(DeviceLinks.Code("https://example.com/pair?"));
        Assert.Null(DeviceLinks.Code(code + " " + code));
        Assert.True(DeviceLinks.BeginsCode("") && DeviceLinks.BeginsCode("Rivulet://p") && !DeviceLinks.BeginsCode("http"));
        Assert.Equal("4:32", DeviceLinks.Left(272_000, 0));
        Assert.Equal("0:00", DeviceLinks.Left(1, 5));
    }

    [Fact]
    public void WritesACommandForTheTerminal()
    {
        var phone = Device(LinkState.Connected);
        Assert.Equal("rivulet --device iPhone status", DeviceLinks.Command(phone, null));
        Assert.Equal("rivulet --device \"我的 手机\" status", DeviceLinks.Command(phone with { Name = "我的 手机" }, null));
        // What the terminal would read more into, or another device has too, goes by its identifier.
        Assert.Equal("rivulet --device a status", DeviceLinks.Command(phone with { Name = "a$b" }, null));
        Assert.Equal("rivulet --device=-x status", DeviceLinks.Command(phone with { Id = "-x", Name = "-y" }, null));
        Assert.Equal("rivulet --device a status", DeviceLinks.Command(phone, new() { Devices = [phone, phone with { Id = "b" }] }));
        Assert.Equal("& \"C:\\Program Files\\Rivulet\\rivulet.exe\" --device iPhone status", DeviceLinks.Command(phone, null, @"C:\Program Files\Rivulet\rivulet.exe"));
    }

    [Fact]
    public void DrawsAQrCode()
    {
        static string Print(QrCode code) => Convert.ToHexStringLower(SHA256.HashData(Encoding.ASCII.GetBytes(string.Concat(from y in Enumerable.Range(0, code.Size) from x in Enumerable.Range(0, code.Size) select code[x, y] ? '1' : '0'))))[..16];
        // As read back by the system's own reader on macOS.
        foreach (var (length, size, print) in Codes)
        {
            var code = QrCode.Of(new string('a', length))!;
            Assert.Equal((size, print), (code.Size, Print(code)));
        }
        Assert.Null(QrCode.Of(new string('a', 2332)));
    }

    private static readonly (int Length, int Size, string Print)[] Codes = [(14, 21, "8a88af3acf2b2d78"), (180, 53, "51e9eeb42b7c34fe"), (660, 97, "a5a9d0f3d4a1a74c"), (2331, 177, "7579c547c2b13dc3")];

    [Fact]
    public async Task PairsByACodeOnScreen()
    {
        var sample = await Sample.Open();
        var model = new PairingModel(sample.Store);
        await model.Make();
        Assert.IsType<PairingModel.Phase.Waiting>(model.Now);
        sample.Kernel.EndPairing(LinkPairingState.Paired, Device(LinkState.Connected, name: "新手机", id: "new"));
        await sample.Store.LoadLinks();
        model.Read();
        Assert.Equal(("new", "新手机"), (((PairingModel.Phase.Paired)model.Now).Device, model.Device?.Name));

        // Taken back by someone else.
        var other = new PairingModel(sample.Store);
        await other.Make();
        await sample.Store.Connection.Call(Methods.LinkCancelPairing, new Empty());
        await sample.Store.LoadLinks();
        other.Read();
        Assert.IsType<PairingModel.Phase.Ended>(other.Now);

        // Closing takes back what nobody read.
        var gone = new PairingModel(sample.Store);
        await gone.Make();
        await gone.Close();
        await sample.Store.LoadLinks();
        Assert.Null(sample.Store.Links!.Pairing);
    }

    [Fact]
    public async Task JoinsAndFollows()
    {
        var sample = await Sample.Open();
        var model = new JoinModel(sample.Store, "PC", follow: true);
        model.Edit("https://example.com");
        Assert.NotNull(model.Error);
        model.Edit("rivulet://pair?v=1&n=Mac&s=expired");
        await model.Pair();
        Assert.NotNull(model.Error);
        Assert.Null(model.Device);
        model.Edit("rivulet://pair?v=1&n=Mac&s=x");
        await model.Pair();
        Assert.Equal("Mac", model.Device?.Name);
        // The name is taken here already.
        await model.Follow(model.Profiles![0]);
        Assert.Equal("日常 2", model.Followed);
        await sample.Store.Refresh();
        Assert.True(sample.Store.Followed);
        Assert.Equal(FollowState.Current, sample.Store.Follow?.State);
        await sample.Store.StopFollowing("日常 2");
        Assert.False(sample.Store.Followed);
        Assert.Null(sample.Store.Follow);
    }

    /// <summary>Only paired with, it is not asked for a configuration, and does not let itself be followed.</summary>
    [Fact]
    public async Task PairsWithoutFollowing()
    {
        var sample = await Sample.Open();
        var model = new JoinModel(sample.Store, "PC", follow: false);
        model.Edit("rivulet://pair?v=1&n=Mac&s=x");
        await model.Pair();
        Assert.True(model.Done);
        Assert.False(sample.Asked.OfType<LinkJoin>().Single().Follow);
        Assert.Contains(sample.Store.Links!.Devices, d => d.Id == model.Device!.Id);

        var later = new JoinModel(sample.Store, model.Device!);
        await later.List();
        Assert.Null(later.Profiles);
        Assert.Equal(("Mac 没有打开允许跟随", true), (later.Error, later.Next?.Contains("allow-follow", StringComparison.Ordinal)));
        Assert.False(later.Done);
    }

    /// <summary>Its file says only whom it follows and what was added here.</summary>
    [Fact]
    public async Task AFollowedConfigurationIsShownWhole()
    {
        var sample = await Sample.Open(SampleKernel.Followed);
        var view = sample.Store.Config!;
        Assert.True(view.File.Config.TryGetProperty("follow", out _) && !view.File.Config.TryGetProperty("rules", out _));
        var model = new ConfigModel(sample.Store);
        model.Open();
        await Sample.Until(() => model.Profiles.Count > 0 && model.Draft.Text.Length > 0);
        var whole = ConfigText.Parse(model.Text!)!.Value;
        Assert.False(whole.TryGetProperty("follow", out _));
        foreach (string section in new[] { "nodes", "groups", "rules" }) Assert.True(JsonElement.DeepEquals(view.Config.GetProperty(section), whole.GetProperty(section)));
        Assert.Equal((model.Text, true), (model.Draft.Text, model.Draft.ReadOnly));
        // How old it is comes from what was received, not from that file.
        var profile = model.Profiles.First(p => p.Current);
        var version = sample.Store.Follow!.Version!;
        Assert.Equal(version.ModifiedAtMs, DeviceLinks.Changed(profile, sample.Store.Follow));
        Assert.Equal(version.ReceivedAtMs, DeviceLinks.Changed(profile, sample.Store.Follow with { Version = version with { ModifiedAtMs = null } }));
        Assert.Null(DeviceLinks.Changed(profile with { Current = false }, sample.Store.Follow));
        Assert.Equal(5UL, DeviceLinks.Changed(new() { Name = "a", Current = false, ModifiedAtMs = 5 }, sample.Store.Follow));
        // Its copy follows nobody.
        await model.Copy(profile.Name, ImportPlan.Unique(profile.Name, model.Names));
        await Sample.Until(() => model.LookedText is not null);
        Assert.False(ConfigText.Parse(model.Text!)!.Value.TryGetProperty("follow", out _));
        model.Close();
    }

    [Fact]
    public async Task ChangesOnlyWhatWasAddedHere()
    {
        var sample = await Sample.Open("followed");
        var store = sample.Store;
        Assert.True(store.Followed && store.Editable("us-naive") && store.Editable("airport"));
        Assert.False(store.Editable("hk-naive") || store.Editable("proxy"));

        JsonElement File() => store.Config!.File.Config;
        async Task Save(Edit? edit) => Assert.Null(await new EditDesk(store).Apply(edit!, Life.Always, store.Config!.File.Path));

        // A new one goes into the other device's group by an entry that only adds.
        var draft = ComponentDraft.NewNode(store, "proxy")!;
        draft.Name = "mine";
        await Save(draft.Edit);
        Assert.Equal(["us-naive", "mine"], ComponentChange.Texts(FieldText.Object(ComponentChange.Find(File(), "groups", "proxy"))["members"]));
        Assert.Contains("mine", store.Members("proxy"));
        Assert.Contains("hk-naive", store.Members("proxy"));

        // Another name, and out of the group: the entry goes with the last member.
        draft = ComponentDraft.Of(store, "mine")!;
        Assert.True(draft.MemberOf["proxy"]);
        draft.Name = "yours";
        draft.MemberOf["proxy"] = false;
        await Save(draft.Edit);
        Assert.False(ComponentDraft.Of(store, "yours")!.MemberOf["proxy"]);
        await Save(Removal.Of(store, "nodes", "us-naive"));
        await Save(Removal.Of(store, "nodes", "yours"));
        Assert.Empty(DeviceShape.List(File(), "groups"));
        Assert.Empty(DeviceShape.List(File(), "nodes"));
        Assert.Contains("hk-naive", store.Members("proxy"));

        // A source's nodes can be put into a group as well.
        var source = SourceDraft.Of(store, "airport")!;
        source.TakenBy["proxy"] = true;
        await Save(source.Edit);
        Assert.True(SourceDraft.Of(store, "airport")!.TakenBy["proxy"]);
    }

    [Fact]
    public async Task GivesWhatHasNoEffectAnotherName()
    {
        var sample = await Sample.Open("followed-refused");
        var store = sample.Store;
        // The one in effect by that name is the other device's.
        Assert.False(store.Editable("hk-naive"));
        var draft = ComponentDraft.Of(store, "hk-naive")!;
        Assert.Equal("mine.example.net:443", FieldText.Text(draft.Value["server"]));
        Assert.NotNull(draft.Problem);
        draft.Name = "hk-mine";
        Assert.Null(draft.Problem);
        Assert.Null(await new EditDesk(store).Apply(draft.Edit!, Life.Always, store.Config!.File.Path));
        Assert.NotNull(store.Summary.Find("hk-mine"));
        Assert.NotNull(store.Summary.Find("hk-naive"));
        Assert.Equal("对方没有组 work 了", DeviceLinks.LeftOut(store.Follow!.LeftOut![1]));
    }

    [Fact]
    public void ImportsIntoWhatFollows()
    {
        var file = Json("""{"follow":{"device":"d","profile":"p"}}""");
        string nodes = ImportPlan.AddNodes(file, [Json("""{"name":"a","type":"naive"}""")], "proxy", ["a"]);
        Assert.Contains("\"a 2\"", nodes, StringComparison.Ordinal);
        Assert.Contains("""{"op":"upsert","section":"groups","name":"proxy","value":{"name":"proxy","members":["a 2"]}}""", nodes, StringComparison.Ordinal);
        // Where traffic goes is the other device's to say.
        Assert.DoesNotContain("final", nodes, StringComparison.Ordinal);
        Assert.DoesNotContain("groups", ImportPlan.AddSource(file, "https://sub.airport.example/x", "airport", []), StringComparison.Ordinal);
        Assert.DoesNotContain("follow", ImportPlan.Blank(file), StringComparison.Ordinal);
    }
}
