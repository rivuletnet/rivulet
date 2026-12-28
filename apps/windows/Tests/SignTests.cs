using System.Reflection;
using System.Runtime.CompilerServices;
using System.Text.RegularExpressions;
using Rivulet.Control;

namespace Rivulet.Tests;

public sealed partial class SignTests
{
    private static IEnumerable<(string Name, string Shape)> Of(Type type) => type.GetFields(BindingFlags.Public | BindingFlags.Static).Where(f => f.FieldType == typeof(Symbol))
        .Select(f => (f.Name, Symbol: (Symbol)f.GetValue(null)!)).Select(x => (x.Name, x.Symbol.Font ?? x.Symbol.Outline!));

    [Fact]
    public void NoTwoObjectsShareAShape()
    {
        var signs = Of(typeof(Signs)).ToList();
        Assert.True(signs.Count > 20);
        Assert.All(signs.GroupBy(s => s.Shape), same => Assert.Single(same));
        // Nor does what a control does look like an object.
        Assert.All(Of(typeof(Symbol)), s => Assert.DoesNotContain(signs, sign => sign.Shape == s.Shape));
    }

    [Fact]
    public void AnObjectLooksTheSameEverywhere()
    {
        var store = new KernelStore(new SampleKernel());
        Symbol About(ConclusionObjectKind kind) => Signs.Of(new ConclusionObject { Kind = kind, Name = "a" }, store);
        void Same(Symbol sign, params Symbol[] places) => Assert.All(places, place => Assert.Same(sign, place));
        Same(Signs.Node, Signs.Of(PageKind.Nodes), Signs.Of(NoticeTopic.Nodes), Signs.Of(ConfigPart.Nodes), Signs.Of(LogKind.Node), About(ConclusionObjectKind.Node));
        Same(Signs.Group, Signs.Of(ConfigPart.Groups), About(ConclusionObjectKind.Group));
        Same(Signs.Rule, Signs.Of(PageKind.Rules), Signs.Of(ConfigPart.Rules));
        Same(Signs.RuleSet, Signs.Of(NoticeTopic.RuleSets), Signs.Of(ConfigPart.RuleSets), Signs.Of(LogKind.RuleSet), About(ConclusionObjectKind.RuleSet));
        Same(Signs.Subscription, Signs.Of(NoticeTopic.Subscriptions), Signs.Of(ConfigPart.Subscriptions), About(ConclusionObjectKind.Subscription));
        Same(Signs.Config, Signs.Of(PageKind.Config), Signs.Of(LogKind.Config), Signs.Of((ProfileInfo?)null));
        Same(Signs.Tailscale, Signs.Of(PageKind.Tailscale), Signs.Of(NoticeTopic.Tailscale), Signs.Of(LogKind.Tailscale), Signs.OfEndpoint(EndpointKind.Tailscale));
        Same(Signs.WireGuard, Signs.Of(PageKind.WireGuard), Signs.OfEndpoint(EndpointKind.WireGuard));
        Same(Signs.Dns, Signs.Of(ConfigPart.Dns), Signs.Of(LogKind.Dns));
        // Pages and topics are each their own thing.
        Assert.Distinct(Enum.GetValues<PageKind>().Select(Signs.Of));
        Assert.Distinct(Enum.GetValues<NoticeTopic>().Select(Signs.Of));
    }

    [Fact]
    public async Task ALineAndANoticeShowWhatTheyNameNotOnlyItsKind()
    {
        var sample = await Sample.Open();
        var down = sample.Store.Attention.OfType<AttentionItem.NodeDown>().First();
        Assert.Same(Signs.Viewer, Signs.Of(new ActivityItem { Key = "", Text = "", Topic = NoticeTopic.Devices }, sample.Store));
        // It leads to the group, where another node can be chosen, but it is a node that is down.
        var item = Activity.Item(down, sample.Store.NetworkName);
        Assert.Equal(ConclusionObjectKind.Group, item.About?.Kind);
        Assert.Same(Signs.Node, Signs.Of(item, sample.Store));
        Assert.Same(Signs.Subscription, Signs.Of(LogWords.Render(new Event.SubscriptionFailed { Data = new() { Name = "airport", Error = "", Category = default, Fallback = default } })!));
        Assert.Same(Signs.Group, Signs.Of(LogWords.Render(new Event.SelectorChanged { Data = new() { Group = "proxy", Member = "tokyo-naive" } })!));
    }

    [Fact]
    public void NothingDrawsAnObjectByItsCharacter()
    {
        var objects = Of(typeof(Signs)).Where(s => s.Shape.Length == 1).ToDictionary(s => s.Shape, s => s.Name);
        var files = Directory.GetFiles(Path.Combine(Path.GetDirectoryName(Here())!, "../App"), "*.cs", SearchOption.AllDirectories);
        Assert.NotEmpty(files);
        Assert.All(files, file => Assert.All(Character().Matches(File.ReadAllText(file)), m => Assert.DoesNotContain(((char)Convert.ToInt32(m.Groups[1].Value, 16)).ToString(), objects.Keys)));
    }

    private static string Here([CallerFilePath] string path = "") => path;

    [GeneratedRegex(@"\\u([0-9A-Fa-f]{4})")]
    private static partial Regex Character();
}
