using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet.Tests;

[Collection("clock")]
public class EndpointTests
{
    [Fact]
    public void KeysAreCurve25519()
    {
        // RFC 7748, section 6.1: Bob's keys.
        static string Base64(string hex) => Convert.ToBase64String(Convert.FromHexString(hex));
        Assert.Equal(Base64("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"),
            WireGuardKey.Public(Base64("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb")));
        Assert.NotNull(WireGuardKey.Public(WireGuardKey.Generate()));
        Assert.Null(WireGuardKey.Public("not a key"));
        Assert.Null(WireGuardKey.Public(null));
    }

    private const string Conf = """
        # from a provider
        [Interface]
        PrivateKey = AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=
        Address = 10.7.0.2/32, fd00::2/128
        DNS = 10.7.0.1
        MTU = 1380

        [Peer]
        PublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=
        PresharedKey = TrMvSoP4jYQlY6RIzBgbssQqY3vxI2Pi+y71lOWWXX0=
        AllowedIPs = 0.0.0.0/0
        AllowedIPs = ::/0
        Endpoint = [2001:db8::1]:51820
        PersistentKeepalive = 25
        """;

    [Fact]
    public void ConfFilesComeApart()
    {
        var conf = WireGuardConf.Parse(Conf);
        Assert.Equal(["DNS"], conf.Ignored);
        Assert.Equal(1380, conf.Shared["mtu"]!.GetValue<long>());
        var draft = new EndpointDraft(EndpointKind.WireGuard, "home", conf.Shared, conf.Device);
        draft.Peers.AddRange(conf.Peers);
        Assert.Null(draft.Problem(new HashSet<string>(), true));
        // The configuration has the peer without its secret; this device has the secret under the peer's key.
        var peer = draft.Entry["peers"]![0]!;
        Assert.Equal("2001:db8::1", peer["address"]!.GetValue<string>());
        Assert.Equal(["0.0.0.0/0", "::/0"], peer["allowed_ips"]!.AsArray().Select(a => a!.GetValue<string>()));
        Assert.DoesNotContain("pre_shared", draft.Entry.ToJsonString());
        Assert.Equal("TrMvSoP4jYQlY6RIzBgbssQqY3vxI2Pi+y71lOWWXX0=", draft.Identity["peers"]!["xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg="]!["pre_shared_key"]!.GetValue<string>());
        // Taken apart and put together again it is the same.
        var again = new EndpointDraft(draft.Type, draft.Name, draft.Entry, draft.Identity);
        Assert.True(JsonNode.DeepEquals(draft.Entry, again.Entry));
        Assert.True(JsonNode.DeepEquals(draft.Identity, again.Identity));
        Assert.Contains("第 2 行", Assert.Throws<WireGuardConf.LineException>(() => WireGuardConf.Parse("[Interface]\nwhat")).Message);
        Assert.Throws<FormatException>(() => WireGuardConf.Parse("# nothing"));
    }

    [Fact]
    public async Task TailnetScopesProbesAndExitNode()
    {
        var sample = await Sample.Open();
        // Which peer this device leaves through is kept on this device.
        Assert.Contains("exit_node", sample.Store.Catalog.DeviceFieldsOf(EndpointKind.Tailscale).Select(f => f.Name));
        var model = new EndpointsModel(sample.Store);
        await model.Refresh();
        var tailnet = model.Tailnet("ts")!;
        var directory = new PeerDirectory<TailscalePeer>(tailnet.Peers, PeerScope.Relay, p => p.Online, p => p.Path);
        Assert.Equal(directory.Counts[PeerScope.Online], directory.Counts[PeerScope.Direct] + directory.Counts[PeerScope.Relay]);
        Assert.Equal(tailnet.Peers.Count, directory.Counts[PeerScope.Online] + directory.Counts[PeerScope.Offline]);
        Assert.All(directory.Rows, p => Assert.Equal(TailscalePath.Relay, p.Path));

        Assert.Equal("tokyo-vps", ExitNodes.Current(tailnet));
        Assert.Equal("office-pc", ExitNodes.Restorable(tailnet));
        await model.ChooseExit(null, tailnet);
        Assert.Null(ExitNodes.Current(tailnet = model.Tailnet("ts")!));
        // The configured one is not chosen again: the choice is dropped.
        await model.ChooseExit(ExitNodes.Options(tailnet).Single(p => p.Hostname == "office-pc"), tailnet);
        Assert.Equal("office-pc", ExitNodes.Current(tailnet = model.Tailnet("ts")!));
        Assert.Null(ExitNodes.Restorable(tailnet));

        var direct = tailnet.Peers.First(p => p.Path == TailscalePath.Direct);
        await model.Probe("ts", direct, TimeSpan.Zero);
        Assert.Equal((1, false), (model.Ping("ts", direct)!.Samples.Count, model.Ping("ts", direct)!.Running));
        var relayed = directory.Rows[0];
        await model.Probe("ts", relayed, TimeSpan.Zero);
        Assert.Equal(PeerPing.Limit, model.Ping("ts", relayed)!.Answered);
        var gone = tailnet.Peers.First(p => p.Online == false);
        await model.Probe("ts", gone, TimeSpan.Zero);
        Assert.Equal("10 次均无响应", model.Ping("ts", gone)!.Text);
    }

    [Fact]
    public async Task EndpointsThatWaitForTheUser()
    {
        var sample = await Sample.Open(SampleKernel.Setup);
        var model = new EndpointsModel(sample.Store);
        await model.Refresh();
        Assert.All(model.All, e => Assert.True(model.NeedsUser(e)));
        Assert.False(model.WireGuard("wg")!.Works);
        string? page = null;
        model.LoginPage += url => page = url;
        await model.LogIn("ts");
        Assert.StartsWith("https://", page);

        // The keys complete the tunnel without a change to the configuration.
        var editor = EndpointEditor.Of(sample.Store, sample.Store.Summary.Find("wg")!);
        Assert.False(editor.Ready);
        editor.Draft.Device["private_key"] = WireGuardKey.Generate();
        editor.Draft.Device["address"] = new JsonArray("10.8.0.2/32");
        ulong before = sample.Store.Config!.Generation;
        Assert.True(await editor.Save());
        Assert.Equal(before + 1, sample.Store.Config!.Generation);
        Assert.Empty(model.WireGuard("wg")!.Missing);
    }

    [Fact]
    public async Task EndpointsAreAddedAndRemoved()
    {
        var sample = await Sample.Open();
        var model = new EndpointsModel(sample.Store);
        await model.Refresh(wireGuard: true);
        var view = model.WireGuard("wg")!;
        Assert.True(view.Running);
        Assert.Equal((1, 1), (view.Directory("", PeerScope.Online).Rows.Count, view.Directory("192.168.50", PeerScope.All).Rows.Count));

        var editor = EndpointEditor.New(sample.Store, EndpointAddition.WireGuard);
        Assert.Equal("wg-2", editor.Draft.Name);
        Assert.Equal("对端 1 缺公钥", editor.Problem);
        editor.Load(Conf, "home.conf");
        Assert.True(await editor.Save(), editor.Error);
        Assert.Equal("home", sample.Store.Summary.Components.Last(c => c.Role == Role.Endpoint).Name);
        Assert.NotEmpty(DeviceShape.Identity(sample.Store.Device!.Settings, "home"));

        var removal = new EndpointRemoval(sample.Store, sample.Store.Summary.Find("home")!);
        await removal.Check();
        Assert.Null(removal.Error);
        Assert.True(await removal.Remove());
        Assert.Null(sample.Store.Summary.Find("home"));
    }

    /// <summary>Tailscale needs nothing filled in; only a control server of one's own is asked for first.</summary>
    [Fact]
    public async Task TailscaleIsWrittenAtOnce()
    {
        var sample = await Sample.Open();
        var model = new EndpointsModel(sample.Store);
        string? name = await model.AddTailscale();
        Assert.Equal("ts-2", name);
        await model.Refresh(wireGuard: false);
        string? page = null;
        model.LoginPage += url => page = url;
        await model.LogIn(name!);
        Assert.StartsWith("https://", page);
        var added = sample.Store.Summary.Find("ts-2")!;
        Assert.Equal((EndpointKind.Tailscale, JsonValueKind.True), (added.Type, DeviceShape.Get(added.Value, "accept_routes")!.Value.ValueKind));

        var own = EndpointEditor.New(sample.Store, EndpointAddition.TailscaleOwnServer);
        Assert.Equal((false, "要填服务器地址"), (own.Ready, own.Problem));
        own.Draft.Shared["control_url"] = EndpointKind.OwnServerExample;
        Assert.True(await own.Save(), own.Error);
        Assert.Equal(EndpointKind.OwnServerExample, DeviceShape.Text(sample.Store.Summary.Find("ts-3")!.Value, "control_url"));

        static string[] First(string type, Catalog catalog, bool server = false) => [.. EndpointDraft.Layout(type, catalog, server).Primary.Select(f => f.Name)];
        var catalog = sample.Store.Catalog;
        Assert.Equal(["hostname", "accept_routes"], First(EndpointKind.Tailscale, catalog));
        Assert.Equal(["control_url", "auth_key"], First(EndpointKind.Tailscale, catalog, true));
        Assert.Equal(["exit_node", "advertise_exit_node", "advertise_routes", "control_url", "auth_key"], EndpointDraft.Layout(EndpointKind.Tailscale, catalog).More.Take(5).Select(f => f.Name));
    }

    /// <summary>Whoever goes away without a login leaves nothing behind; one there before stays.</summary>
    [Fact]
    public async Task TailscaleStaysOnlyWithALogin()
    {
        var sample = await Sample.Open();
        var model = new EndpointsModel(sample.Store);
        await model.Refresh();
        int pages = 0;
        model.LoginPage += _ => pages++;
        // Only looked at.
        Assert.False(await new TailscaleJoin(model).Leave());
        Assert.Null(sample.Store.Summary.Find("ts-2"));

        var join = new TailscaleJoin(model);
        await join.LogIn();
        // The kernel says that it waits for a login.
        await model.Refresh();
        await Sample.Until(() => pages == 1);
        Assert.Equal("ts-2", join.Name);
        Assert.NotNull(sample.Store.Summary.Find("ts-2"));
        // The page again, not another endpoint.
        await join.LogIn();
        Assert.Equal(("ts-2", 2), (join.Name, pages));
        Assert.False(await join.Leave());
        Assert.Null(sample.Store.Summary.Find("ts-2"));
        Assert.False(model.LoginAsked("ts-2"));
        await join.LogIn();
        Assert.Equal(2, pages);

        // Away while it is being added.
        join = new(model);
        var adding = join.LogIn();
        Assert.False(await join.Leave());
        await adding;
        Assert.Equal((null, 2), (sample.Store.Summary.Find("ts-2"), pages));

        join = new(model, "ts");
        Assert.True(join.Done);
        Assert.True(await join.Leave());
        Assert.NotNull(sample.Store.Summary.Find("ts"));
    }

    /// <summary>The app was closed before the login came through: the next one takes the endpoint out, unless somebody logged in meanwhile.</summary>
    [Fact]
    public async Task ALoginLeftWithTheAppLeavesNothingBehind()
    {
        var sample = await Sample.Open();
        string? kept = null;
        EndpointsModel App()
        {
            var model = new EndpointsModel(sample.Store);
            model.Remember(kept, name => kept = name);
            return model;
        }
        var first = App();
        await new TailscaleJoin(first).LogIn();
        Assert.Equal("ts-2", kept);
        // While its own login goes on nothing takes it away.
        await first.Refresh();
        Assert.NotNull(sample.Store.Summary.Find("ts-2"));

        sample.Refuses = p => p is WritePatch ? "no" : null;
        await App().Refresh();
        await Task.Delay(100);
        Assert.Equal("ts-2", kept);
        sample.Refuses = _ => null;
        await App().Refresh();
        await Sample.Until(() => sample.Store.Summary.Find("ts-2") is null && kept is null);

        // Somebody logged in, or took it out: there is nothing to do but forget it.
        foreach (string other in new[] { "ts", "gone" })
        {
            kept = other;
            await App().Refresh();
            await Sample.Until(() => kept is null);
        }
        Assert.NotNull(sample.Store.Summary.Find("ts"));

        // Turning back in time leaves nothing to remember.
        var join = new TailscaleJoin(App());
        await join.LogIn();
        Assert.Equal("ts-2", kept);
        Assert.False(await join.Leave());
        Assert.Null(kept);
    }

    /// <summary>A followed configuration takes endpoints of one's own; of the other device's, only this device's part is set.</summary>
    [Fact]
    public async Task EndpointsOfOnesOwnInAFollowedConfiguration()
    {
        var sample = await Sample.Open("followed");
        var store = sample.Store;
        IEnumerable<string> Proxy() => DeviceShape.List(ComponentChange.Find(store.Summary.Config, "groups", "proxy")!.Value, "members").Select(m => m.GetString()!);
        var theirs = EndpointEditor.Of(store, store.Summary.Find("wg")!);
        Assert.True(theirs.Theirs);
        Assert.Empty(theirs.MemberOf);

        var editor = EndpointEditor.New(store, EndpointAddition.WireGuard);
        editor.Load(Conf, null);
        Assert.Equal("wg-2", editor.Draft.Name);
        editor.MemberOf["proxy"] = true;
        Assert.True(await editor.Save(), editor.Error);
        Assert.Contains("wg-2", Proxy());
        Assert.True(store.Editable("wg-2"));
        Assert.False(store.Editable("wg"));

        // Leaving the group is a change of its own.
        var again = EndpointEditor.Of(store, store.Summary.Find("wg-2")!);
        Assert.Equal((false, true, false), (again.Theirs, again.MemberOf["proxy"], again.Ready));
        again.MemberOf["proxy"] = false;
        Assert.True(await again.Save(), again.Error);
        Assert.DoesNotContain("wg-2", Proxy());

        again.MemberOf["proxy"] = true;
        Assert.True(await again.Save(), again.Error);
        var removal = new EndpointRemoval(store, store.Summary.Find("wg-2")!);
        await removal.Check();
        Assert.Null(removal.Error);
        Assert.True(await removal.Remove());
        Assert.Null(store.Summary.Find("wg-2"));
        Assert.DoesNotContain("wg-2", Proxy());
    }

    [Fact]
    public async Task FormsFollowTheSchema()
    {
        var catalog = (await Sample.Open()).Store.Catalog;
        var (primary, more) = EndpointDraft.Layout(EndpointKind.WireGuard, catalog);
        Assert.Equal(["private_key", "address"], primary.Select(f => f.Name));
        Assert.DoesNotContain(more, f => f.Name is "peers" or "workers");
        Catalog.InputKind Kind(string type, string field) => catalog.Input(EndpointDraft.Layout(type, catalog) is var l ? l.Primary.Concat(l.More).First(f => f.Name == field) : null!).Kind;
        Assert.Equal(Catalog.InputKind.Secret, Kind(EndpointKind.WireGuard, "private_key"));
        Assert.Equal(Catalog.InputKind.List, Kind(EndpointKind.WireGuard, "address"));
        Assert.Equal(Catalog.InputKind.Number, Kind(EndpointKind.WireGuard, "listen_port"));
        Assert.Equal(Catalog.InputKind.Toggle, Kind(EndpointKind.Tailscale, "accept_routes"));
        // Every field of every type has titles and an input.
        foreach (var spec in new[] { Role.Node, Role.Group, Role.Endpoint }.SelectMany(catalog.OfRole)) Assert.All(spec.Fields, f => Assert.All(catalog.Input(f).Choices, c => Assert.True(c.Value.ValueKind != JsonValueKind.Null, $"{spec.Type}.{f.Name}")));
    }
}
