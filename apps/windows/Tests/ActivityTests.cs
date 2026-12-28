using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

/// <summary>Where a click on what happened lately leads.</summary>
[Collection("clock")]
public class ActivityTests
{
    private static readonly HistoryChanges Nothing = JsonSerializer.Deserialize<HistoryChanges>("""{"items":[],"control_changed":false,"dns_rules_changed":false,"dns_settings_changed":false,"latency_test_changed":false,"route_rules_changed":false,"route_settings_changed":false,"rules_moved":false,"subscriptions_changed":false}""", Wire.Options)!;

    private static TimelineEntry Entry(string happened, string? network = "n-home", ulong at = 100) =>
        new() { AtMs = at, NetworkId = network, Event = JsonSerializer.Deserialize<Event>(happened, Wire.Options)!, Level = ConclusionLevel.Passing };

    private static string Conclusion(string kind, string about, string name, string args = "{}") =>
        $$$"""{"kind":"conclusion_started","data":{"key":"k","kind":"{{{kind}}}","level":"tells_why","object":{"kind":"{{{about}}}","name":"{{{name}}}"},"args":{{{args}}},"since_ms":1,"text":"","scope":"device","evidence":{"count":1,"first_ms":1,"last_ms":1} } }""";

    private static Role? Roles(string name) => name switch { "proxy" => Role.Group, "direct" => Role.Direct, "hk" => Role.Node, _ => null };

    private static object? Lead(string happened, string? network = "n-home") => ActivityPlace.Of(Entry(happened, network), Roles) is ActivityPlace.At at ? (at.Page, at.Target) : null;

    [Fact]
    public void AnEventLeadsToWhatItIsAbout()
    {
        object Page(PageKind page, object? target = null) => (page, target);
        object Exit(string name) => Page(PageKind.Insight, LinkPoint.Exit(name, name));
        object Net(string id) => Page(PageKind.Insight, new NetworkPoint(id));
        Assert.Equal(Page(PageKind.Nodes, "proxy"), Lead("""{"kind":"selector_changed","data":{"group":"proxy","member":"hk"}}"""));
        Assert.Equal(Page(PageKind.Home), Lead("""{"kind":"mode_changed","data":{"mode":"rule","previous":"direct"}}"""));
        Assert.Equal(Page(PageKind.Logs), Lead("""{"kind":"memory_reclaimed","data":{"freed_bytes":100,"source":"system"}}"""));
        Assert.Equal(Net("n-2"), Lead("""{"kind":"network_changed","data":{"change":"started","network":{"id":"n-2","kind":"wifi","name":"办公室"}}}"""));
        // An automatic group's new node; the network when that is none, the group when it is not known where.
        string Switched(string member) => $$$"""{"kind":"group_switched","data":{"group":"auto","member":"{{{member}}}","network":"tcp","reason":"probe"}}""";
        Assert.Equal((Exit("hk"), Net("n-home"), Page(PageKind.Nodes, "auto")), (Lead(Switched("hk")), Lead(Switched("direct")), Lead(Switched("hk"), null)));
        Assert.Equal((Exit("hk"), Page(PageKind.Nodes, "proxy")), (Lead(Conclusion("node_slow", "node", "hk")), Lead(Conclusion("group_down", "group", "proxy"))));
        Assert.Equal((Net("n-1"), Net("n-home"), Page(PageKind.Logs)), (Lead(Conclusion("dns_slow", "network", "n-1")), Lead(Conclusion("dns_slow", "network", "")), Lead(Conclusion("dns_slow", "network", ""), null)));
        Assert.Equal(Page(PageKind.Insight, new LinkPoint(LinkKey.Site("example.org"), "Named")), Lead(Conclusion("service_down", "site", "example.org", """{"site_name":"Named"}""")));
        Assert.Equal(Page(PageKind.Insight, new LinkPoint(new(FlowAxis.Source, @"C:\a\b.exe", FlowOriginKind.App), "b.exe")), Lead(Conclusion("failing_more", "app", @"C:\\a\\b.exe")));
        Assert.Equal((Page(PageKind.Home), Page(PageKind.Insight, InsightModel.ActiveTarget), Page(PageKind.Logs)),
            (Lead(Conclusion("capture_external", "device", "tun")), Lead(Conclusion("flow_limit", "device", "")), Lead(Conclusion("state_not_saved", "device", ""))));
        Assert.Equal((Page(PageKind.Config), Page(PageKind.Nodes, "airport")),
            (Lead(Conclusion("subscription_expired", "subscription", "airport", """{"managed":"true"}""")), Lead(Conclusion("subscription_expired", "subscription", "airport"))));
        Assert.Equal(new ActivityPlace.About(new(Viewer: "phone")), ActivityPlace.Of(Entry(Conclusion("device_viewing", "device", "x", """{"device":"phone"}""")), Roles));
        Assert.Equal(new ActivityPlace.About(new(Change: 7)), ActivityPlace.Of(Entry(Conclusion("change_left", "device", "x", """{"change":"7"}""")), Roles));
    }

    /// <summary>Each of what is told of the configuration is found as the version that made it so, and nothing else in its place.</summary>
    [Fact]
    public void AChangeIsFoundAmongTheVersions()
    {
        static HistoryEntry Version(ulong generation, HistorySource? source) => new() { Generation = generation, Source = source, AppliedAtMs = generation * 10, Changes = Nothing, Profile = "日常" };
        var noted = new HistoryOverlay { Id = 7, Count = 1, Ops = [] };
        HistoryEntry[] history =
        [
            Version(1, HistorySource.Startup), Version(2, HistorySource.ProfileSwitch) with { Switched = true, Profile = "测试" }, Version(3, HistorySource.OverlayAdded) with { Overlays = [noted] },
            Version(4, HistorySource.OverlayExpired) with { Ended = [noted] }, Version(5, HistorySource.ProfileSwitch) with { Switched = true, Profile = "测试" }, Version(6, HistorySource.Write),
        ];
        ulong? Found(string happened, ulong at = 100) => VersionAim.Of(Entry(happened, at: at))!.In(history)?.Generation;
        string Overlay(string kind, ulong id) => $$$"""{"kind":"{{{kind}}}","data":{"id":{{{id}}},"actor":"App","created_at_ms":1,"ops":[]}}""";
        Assert.Equal((6UL, null), (Found("""{"kind":"config_applied","data":{"generation":6,"source":"write"}}"""), Found("""{"kind":"config_applied","data":{"generation":9,"source":"write"}}""")));
        Assert.Equal((3UL, 4UL, 4UL, null), (Found(Overlay("overlay_added", 7)), Found(Overlay("overlay_expired", 7)), Found(Overlay("overlay_removed", 7)), Found(Overlay("overlay_added", 8))));
        // Switched to twice: the one of that time.
        Assert.Equal((2UL, 5UL, null), (Found("""{"kind":"profile_changed","data":{"name":"测试"}}""", 40), Found("""{"kind":"profile_changed","data":{"name":"测试"}}"""), Found("""{"kind":"profile_changed","data":{"name":"别的"}}""")));
    }

    [Fact]
    public void ASwitchIsToldOnce()
    {
        TimelineEntry[] timeline = [Entry("""{"kind":"config_applied","data":{"generation":2,"source":"profile_switch"}}"""), Entry("""{"kind":"profile_changed","data":{"name":"测试"}}""")];
        var told = Activity.Of([], [], timeline, null, null, _ => null, 200).Recent;
        Assert.Equal(["切到配置 测试"], told.Select(e => e.Text));
    }

    /// <summary>Looking at a change of another configuration does not turn to it, and a version no longer kept marks no other.</summary>
    [Fact]
    public async Task LookingAtAnotherConfigurationLeavesTheOneInUse()
    {
        var sample = await Sample.Open();
        var model = new ConfigModel(sample.Store);
        model.Open();
        await Sample.Until(() => model.Profiles.Count > 1 && model.History.Count > 0);
        string current = model.Current!, other = model.Profiles.First(p => p.Name == "测试").Name;
        model.Seek(VersionAim.Of(Entry($$$"""{"kind":"profile_changed","data":{"name":"{{{other}}}"} }"""))!);
        await Sample.Until(() => model.Shown == other && model.Seeking);
        Assert.Equal((current, null), (model.Current, model.Sought));
        model.Seek(new(12_345, HistorySource.Write));
        await Sample.Until(() => model.Shown == current && model.Seeking);
        Assert.Equal((null, 2), (model.Sought, model.Seeks));
        Assert.Equal(model.History, model.Versions);
        Assert.Equal(current, model.Current);
        Assert.DoesNotContain(sample.Asked, a => a is ProfileSelection);
        model.Close();
    }

    /// <summary>The network's discoveries come from the top, whatever was looked at last.</summary>
    [Fact]
    public async Task ANetworkShowsItsDiscoveries()
    {
        var sample = await Sample.Open();
        var insight = new InsightModel(sample.Store);
        insight.Open();
        insight.Discovery.Search = "x";
        insight.ShowNetwork("n-office");
        Assert.Equal((InsightView.Discoveries, "n-office", "", null), (insight.View, insight.Discovery.Network, insight.Discovery.Search, insight.Discovery.Selection));
        insight.Close();
    }
}
