using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet.Tests;

public sealed class EditTests
{
    private static readonly TimeSpan Now = TimeSpan.Zero;

    private static async Task<JsonElement> File(Sample sample) => (await sample.Store.Connection.Call(Methods.ConfigGet)).File.Config;
    private static JsonElement? Find(JsonElement config, string section, string name) => ComponentChange.Find(config, section, name);

    private static async Task<EditSession> Saved(Sample sample, Func<Edit?> edit, Func<string?>? problem = null)
    {
        var session = new EditSession(new(sample.Store), edit, problem ?? (() => null), pause: Now);
        Assert.True(await session.Save(), session.Error);
        return session;
    }

    /// <summary>A subscription's nodes among the members stay before what they were before.</summary>
    [Fact]
    public void ASubscriptionsNodesStayInPlace()
    {
        static string After(params string[] names)
        {
            var group = JsonNode.Parse("""{"members":["mine",{"subscription":"airport"},"direct"]}""")!.AsObject();
            ComponentChange.Set(group, "members", names);
            Assert.Equal(names, ComponentChange.Texts(group["members"]));
            return group["members"]!.ToJsonString();
        }
        Assert.Equal("""["mine",{"subscription":"airport"},"direct","new"]""", After("mine", "direct", "new"));
        Assert.Equal("""[{"subscription":"airport"},"direct"]""", After("direct"));
        Assert.Equal("""["mine",{"subscription":"airport"}]""", After("mine"));
        Assert.Equal("""[{"subscription":"airport"}]""", After());
    }

    [Fact]
    public async Task RenamesANodeWhereverItStands()
    {
        var sample = await Sample.Open();
        string node = sample.Store.Summary.Components.First(c => c.Role == Role.Node && ComponentDraft.Of(sample.Store, c.Name)!.MemberOf.Any(m => m.Value)).Name;
        var draft = ComponentDraft.Of(sample.Store, node)!;
        string group = draft.MemberOf.First(m => m.Value).Key;
        Assert.Null(draft.Edit);
        draft.Name = "renamed";
        Assert.Null(draft.Problem);
        // The kernel changes the name wherever it stands; nothing else is sent.
        Assert.Equal($$"""[{"op":"rename","section":"nodes","name":"{{node}}","to":"renamed"}]""", draft.Edit!.Make(sample.Store.Config!)!.File!.ToJsonString());
        await Saved(sample, () => draft.Edit, () => draft.Problem);
        var file = await File(sample);
        Assert.Null(Find(file, "nodes", node));
        var members = ComponentChange.Texts(FieldText.Object(Find(file, "groups", group)!.Value)["members"]);
        Assert.Contains("renamed", members);
        Assert.DoesNotContain(node, members);
        Assert.Contains("renamed", sample.Store.Members(group));
        Assert.DoesNotContain($"\"{node}\"", file.GetRawText());
    }

    /// <summary>A node some group uses now, under a new name.</summary>
    private static async Task<(Sample Sample, string Group, string Node, ComponentDraft Draft)> Renaming()
    {
        var sample = await Sample.Open();
        string group = sample.Store.Groups.First(sample.Store.IsManual), node = ComponentChange.Texts(FieldText.Object(Find(sample.Store.Summary.Config, "groups", group)!.Value)["members"])
            .Last(m => sample.Store.Summary.Find(m)?.Role == Role.Node);
        await sample.Store.Select(group, node);
        var draft = ComponentDraft.Of(sample.Store, node)!;
        Assert.Empty(draft.Follows);
        draft.Name = "renamed";
        Assert.Contains($"组「{Nodes.GroupLabel(group)}」", draft.Follows);
        return (sample, group, node, draft);
    }

    [Fact]
    public async Task ANewNameIsTakenBackAtOnce()
    {
        var (sample, group, node, draft) = await Renaming();
        string before = sample.Store.Config!.File.Text!;
        await Saved(sample, () => draft.Edit, () => draft.Problem);
        Assert.Equal("renamed", sample.Store.Selected(group));
        var model = new ConfigModel(sample.Store);
        await Sample.Next(a => model.Changed += a, model.Load);
        Assert.True(model.CanTakeBack);
        Assert.Equal(HistorySource.Write, model.History[0].Source);
        Assert.Contains("renamed", ConfigText.Changes(model.History[0]));
        await model.TakeBack();
        Assert.Equal(before, sample.Store.Config!.File.Text);
        Assert.Equal(node, sample.Store.Selected(group));
        Assert.False(model.CanTakeBack);
    }

    [Fact]
    public async Task AnotherChangeKeepsTheFirstFromBeingTakenBack()
    {
        var (sample, _, _, draft) = await Renaming();
        await Saved(sample, () => draft.Edit, () => draft.Problem);
        var elsewhere = sample.Store.Config!;
        await sample.Store.Connection.Call(Methods.ConfigWrite, new WritePatch { BaseGeneration = elsewhere.Generation, BasePath = elsewhere.File.Path, Config = elsewhere.File.Text + "\n// more\n" });
        Assert.False(EditDesk.CanTakeBack(sample.Store, await sample.Store.Connection.Call(Methods.ConfigGet)));
    }

    [Fact]
    public async Task ANewNameForAWhileComesBackWithTheOldPick()
    {
        var (sample, group, node, draft) = await Renaming();
        var session = new EditSession(new(sample.Store), () => draft.Edit, () => draft.Problem, pause: Now) { Life = Life.Hour };
        Assert.True(await session.Save(), session.Error);
        Assert.Equal("renamed", sample.Store.Selected(group));
        await Ended(sample);
        Assert.NotNull(sample.Store.Summary.Find(node));
        Assert.Null(sample.Store.Summary.Find("renamed"));
        Assert.Equal(node, sample.Store.Selected(group));
    }

    [Fact]
    public async Task APickComesBackWithItsNode()
    {
        var (sample, group, node, _) = await Renaming();
        var session = new EditSession(new(sample.Store), () => Removal.Of(sample.Store, "nodes", node), () => null, pause: Now) { Life = Life.Hour };
        Assert.True(await session.Save(), session.Error);
        Assert.NotEqual(node, sample.Store.Selected(group));
        await Ended(sample);
        Assert.Equal(node, sample.Store.Selected(group));
    }

    /// <summary>The newest temporary change ends, as when its time is up.</summary>
    private static async Task Ended(Sample sample)
    {
        var overlay = (await sample.Store.Connection.Call(Methods.OverlayList))[^1];
        await sample.Store.Connection.Call(Methods.OverlayRemove, new RemoveOverlay { Id = overlay.Id });
        sample.Tell(new Notice.OverlayExpired { Generation = 0, Data = overlay });
        await sample.Store.LoadConfig();
        await sample.Store.LoadState();
    }

    [Fact]
    public async Task APickMadeUnderANewNameStaysWhenThatEnds()
    {
        var (sample, group, node, draft) = await Renaming();
        var session = new EditSession(new(sample.Store), () => draft.Edit, () => draft.Problem, pause: Now) { Life = Life.Hour };
        Assert.True(await session.Save(), session.Error);
        string other = sample.Store.Members(group).First(m => m != "renamed" && sample.Store.Summary.Find(m)?.Role == Role.Node);
        await sample.Store.Select(group, other);
        sample.Tell(new Notice.SelectorChanged { Generation = 0, Data = new() { Group = group, Member = other } });
        await Ended(sample);
        Assert.Equal(other, sample.Store.Selected(group));
    }

    [Fact]
    public async Task AnotherLinkBringsItsOwnName()
    {
        var sample = await Sample.Open();
        var draft = ComponentDraft.NewNode(sample.Store, sample.Store.Groups[0])!;
        static System.Text.Json.JsonElement Node(string name) => System.Text.Json.JsonSerializer.SerializeToElement(new { type = "socks", name, server = "192.0.2.1:1080" });
        string first = draft.Name;
        draft.Take(Node("one"));
        Assert.Equal("one", draft.Name);
        draft.Take(Node("two"));
        Assert.Equal("two", draft.Name);
        draft.Take(Node(""));
        Assert.Equal(first, draft.Name);
        draft.Name = "mine";
        draft.Take(Node("three"));
        Assert.Equal("mine", draft.Name);
    }

    [Fact]
    public async Task RefusesWhatANodeCannotBe()
    {
        var sample = await Sample.Open();
        var draft = ComponentDraft.NewNode(sample.Store, sample.Store.Groups[0])!;
        Assert.StartsWith("没有填", draft.Problem);
        string taken = sample.Store.Groups[0];
        draft.Name = taken;
        Assert.Equal($"已经有「{taken}」", draft.Problem);
        draft.Name = "a/b";
        Assert.Equal("这个名称不能用", draft.Problem);
    }

    [Fact]
    public async Task ATypeKeepsWhatBothHave()
    {
        var sample = await Sample.Open();
        var draft = ComponentDraft.NewNode(sample.Store, null)!;
        var types = draft.Types.Where(t => t.Server is not null).Select(t => t.Type).Take(2).ToList();
        draft.SetType(types[0]);
        draft.Value[draft.Spec!.Server!] = "server.example.com:443";
        draft.SetType(types[1]);
        Assert.Equal((types[1], "server.example.com:443"), (draft.Type, FieldText.Text(draft.Value[draft.Spec!.Server!])));
        draft.SetType("hysteria2");
        draft.Value["obfs"] = new JsonObject { ["type"] = "salamander", ["password"] = "private" };
        draft.SetType("tsubasa");
        Assert.Null(draft.Value["obfs"]);
        Assert.Equal("server.example.com:443", FieldText.Text(draft.Value["server"]));
    }

    [Fact]
    public async Task AGroupCannotContainItself()
    {
        var sample = await Sample.Open();
        var draft = ComponentDraft.NewGroup(sample.Store);
        Assert.Equal("没有成员", draft.Problem);
        string first = sample.Store.Groups[0];
        draft.ToggleMember(first);
        Assert.Null(draft.Problem);
        draft.Name = "outer";
        await Saved(sample, () => draft.Edit, () => draft.Problem);
        Assert.Equal([first], sample.Store.Members("outer"));
        var inner = ComponentDraft.Of(sample.Store, first)!;
        Assert.DoesNotContain("outer", inner.Candidates);
        inner.ToggleMember("outer");
        Assert.Equal("「outer」又会用到这个组", inner.Problem);
    }

    [Fact]
    public async Task DeletingTellsWhatStandsInTheWay()
    {
        var sample = await Sample.Open();
        string used = sample.Store.Groups.First(g => Removal.Look(sample.Store, "groups", g)!.Places.Count > 0);
        Assert.All(Removal.Look(sample.Store, "groups", used)!.Places, o => Assert.Contains($"「{sample.Store.Summary.Label(used)}」", o));
        var draft = ComponentDraft.NewGroup(sample.Store);
        draft.ToggleMember("direct");
        draft.Name = "spare";
        await Saved(sample, () => draft.Edit);
        Assert.Empty(Removal.Look(sample.Store, "groups", "spare")!.Places);
        await Saved(sample, () => Removal.Of(sample.Store, "groups", "spare"));
        Assert.DoesNotContain("spare", sample.Store.Groups);
    }

    private static IReadOnlyList<string> NodesOf(string source) => source switch { "a" => ["HK-1", "US (1)", "JP"], "b" => ["SG"], _ => [] };
    private static GroupMembers Members(string group) => new(JsonNode.Parse(group)!.AsObject(), NodesOf);

    private static string Written(GroupMembers members)
    {
        JsonObject o = [];
        members.Write(o);
        return o.ToJsonString(new() { Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping });
    }

    private static string Shown(GroupMembers members) => string.Join(' ', members.Rows.Select(r => r.Source is null ? r.Name : r.Name + "/"));
    private static string Counted(GroupMembers members) => string.Join(" + ", members.Given.Values.Select(g => string.Join(",", g)));

    [Fact]
    public void PicksSubscriptionsAndSingleNodes()
    {
        var group = Members("{}");
        group.Toggle("a");
        Assert.Equal((true, """{"members":[{"subscription":"a"}]}"""), (group.State("a"), Written(group)));
        group.Toggle("a", "US (1)");
        Assert.Null(group.State("a"));
        Assert.Equal(@"^(?:US \(1\))$", group.Sources[0].Exclude.Pattern);
        group.Toggle("b", "SG");
        Assert.Equal(["SG"], group.Taken("b"));
        Assert.Equal(["HK-1", "JP"], group.Taken("a"));
        Assert.Equal(["a", "b"], group.Sources.Select(s => s.Name));
        group.Toggle("a", "US (1)");
        Assert.True(group.State("a"));
        group.Toggle("a");
        group.Toggle("b");
        Assert.Equal((0, "{}"), (group.Rows.Count, Written(group)));
    }

    [Fact]
    public void ASubscriptionWithoutNodesYetIsKept()
    {
        var group = Members("""{"members":[{"subscription":"new","include":"^(?:x)$"}]}""");
        Assert.True(group.State("new"));
        group.Toggle("b", "SG");
        Assert.Equal(["new", "b"], group.Sources.Select(s => s.Name));
        Assert.Contains("x", group.Sources[0].Include.Names);
        group.Toggle("new");
        Assert.False(group.State("new"));
        Assert.Equal(["b"], group.Sources.Select(s => s.Name));
    }

    /// <summary>As the kernel writes a group when a provider's configuration becomes the user's own.</summary>
    [Fact]
    public void SubscriptionsAmongMembersAreEditedInPlace()
    {
        const string Text = """{"members":["auto",{"subscription":"a","sort":"name"},"direct"]}""";
        var group = Members(Text);
        Assert.Equal(("auto a/ direct", Text), (Shown(group), Written(group)));
        // One node out, by its name as the kernel would write it.
        group.Toggle("a", "US (1)");
        Assert.Equal(@"^(?:US \(1\))$", group.Sources[0].Exclude.Pattern);
        Assert.Equal(["HK-1", "JP"], group.Taken("a"));
        Assert.Equal("auto a/ direct", Shown(group));
        // Dragged to the top, with what else it says.
        group.Arrange([group.Rows[1].Key, "auto", "direct"]);
        group.Add("new");
        Assert.Equal("""{"members":[{"subscription":"a","sort":"name","exclude":"^(?:US \\(1\\))$"},"auto","direct","new"]}""", Written(group));
        // Another has its own place and filter; without them only names are left.
        group.Toggle("b", "SG");
        Assert.Equal("a/ auto direct new b/", Shown(group));
        Assert.NotEqual(group.Sources[0].Exclude.Pattern, group.Sources[1].Exclude.Pattern);
        foreach (var row in group.Rows.Where(r => r.Source is not null).ToList()) group.Remove(row.Key);
        Assert.Equal("""{"members":["auto","direct","new"]}""", Written(group));
        Assert.Equal(["US-1", "JP"], NamePattern.Of(@"^(?:US\-1|JP)$").Names);
    }

    /// <summary>Where the provider's order is not that of its nodes, a subscription stands in runs.</summary>
    [Fact]
    public void OneSubscriptionInSeveralPlacesKeepsThem()
    {
        const string Text = """{"members":[{"subscription":"a","include":"^(?:JP)$"},"auto",{"subscription":"a","include":"^(?:HK\\-1|US \\(1\\))$"}]}""";
        var group = Members(Text);
        Assert.Equal(("a/ auto a/", 3, Text), (Shown(group), group.Rows.Select(r => r.Key).Distinct().Count(), Written(group)));
        Assert.Equal("JP + HK-1,US (1)", Counted(group));
        Assert.True(group.State("a"));
        // Each can be dragged, and narrowed, without the other.
        var (first, last) = (group.Rows[0].Key, group.Rows[2].Key);
        group.Arrange([last, first, "auto"]);
        Assert.Equal("HK-1,US (1) + JP", Counted(group));
        group.Narrow(first, "x", "");
        Assert.Equal(("x", ""), (group.Rows[1].Source!.Include.Custom, group.Rows[0].Source!.Include.Custom));
        group = Members(Text);
        // Each node goes where it is, and comes back with the last ones.
        group.Toggle("a", "JP");
        group.Toggle("a", "HK-1");
        Assert.Equal("""{"members":["auto",{"subscription":"a","include":"^(?:US \\(1\\))$"}]}""", Written(group));
        group.Toggle("a", "JP");
        Assert.Equal((2, "US (1),JP"), (group.Rows.Count, Counted(group)));
        // The only one a place has takes the place with it, not the rest of them in.
        var only = Members("""{"members":[{"subscription":"a","include":"^(?:JP)$"}]}""");
        only.Toggle("a", "JP");
        Assert.Equal("{}", Written(only));
        // What an earlier place gives is not counted again.
        Assert.Equal("JP + HK-1,US (1)", Counted(Members("""{"members":[{"subscription":"a","include":"JP"},{"subscription":"a","sort":"name"}]}""")));
        // Whole again, and whole gone.
        group.Toggle("a");
        Assert.True(group.State("a"));
        group.Toggle("a");
        Assert.Equal("auto", Shown(group));
    }

    /// <summary>A filter stays with its member when the order changes.</summary>
    [Fact]
    public void SubscriptionFiltersStayWithTheirMembers()
    {
        const string Text = """{"members":["direct",{"subscription":"a","include":"^HK|SG"},{"subscription":"b","include":"^HK|SG"}]}""";
        var group = Members(Text);
        Assert.Equal(("direct a/ b/", Text), (Shown(group), Written(group)));
        string a = group.Rows[1].Key, b = group.Rows[2].Key;
        group.Narrow(a, "HK|SG", "JP");
        group.Add("auto");
        Assert.Equal("""{"members":["direct",{"subscription":"a","include":"HK|SG","exclude":"JP"},{"subscription":"b","include":"^HK|SG"},"auto"]}""", Written(group));
        group.Arrange(["direct", "auto", b, a]);
        Assert.Equal("""{"members":["direct","auto",{"subscription":"b","include":"^HK|SG"},{"subscription":"a","include":"HK|SG","exclude":"JP"}]}""", Written(group));
        group.Arrange(["direct", b, "auto", a]);
        Assert.Equal("""{"members":["direct",{"subscription":"b","include":"^HK|SG"},"auto",{"subscription":"a","include":"HK|SG","exclude":"JP"}]}""", Written(group));
        group.Narrow(b, "", "");
        Assert.Equal("HK|SG", group.Sources[1].Include.Pattern);
    }

    [Fact]
    public async Task TheDefaultGoesWithItsMemberOrNode()
    {
        var store = (await Sample.Open()).Store;
        var draft = ComponentDraft.NewGroup(store);
        string source = draft.Sources[0], node = draft.NodesOf(source)[0];
        draft.ToggleMember("direct");
        draft.Regroup(g => g.Toggle(source));
        foreach (string chosen in new[] { "direct", $"{source}/{node}" })
        {
            draft.SetDefault(chosen);
            draft.Regroup(g => g.Arrange([.. g.Rows.Select(r => r.Key).Reverse()]));
            Assert.Equal(chosen, draft.Default);
            if (chosen == "direct") draft.ToggleMember(chosen); else draft.Regroup(g => g.Toggle(source, node));
            Assert.Null(draft.Default);
        }
        Assert.Null(draft.Problem);
        draft.Group.Narrow(draft.Group.Rows[0].Key, "(", "");
        Assert.Equal("名字的正则不对", draft.Problem);
    }

    [Fact]
    public async Task ASubscriptionAmongMembersIsFound()
    {
        var config = JsonSerializer.Deserialize<JsonElement>("""
            {"subscriptions":[{"name":"a"}],
             "groups":[{"name":"g","members":["n",{"subscription":"a","include":"x"},"direct"]},
                       {"name":"h","members":["n",{"subscription":"a"}]}]}
            """);
        var catalog = (await Sample.Open()).Store.Catalog;
        Assert.Equal(["组「g」", "组「h」"], ComponentChange.Mentions("a", config, catalog));
    }

    [Fact]
    public async Task DeletingCallsGroupsWhatTheirPageDoes()
    {
        var sample = await Sample.Open();
        string node = DeviceShape.List(sample.Store.Summary.Config, "groups").Where(g => DeviceShape.Text(g, "name") == "proxy")
            .SelectMany(g => DeviceShape.List(g, "members")).Select(m => m.GetString()!).First();
        string says = Removal.Look(sample.Store, "nodes", node)!.Says;
        Assert.Contains("「代理」", says);
        Assert.DoesNotContain("proxy", says);
    }

    /// <summary>The cases that every client keeps to.</summary>
    [Fact]
    public async Task DeletingTakesWhatIsLeftWithNothingWithIt()
    {
        var catalog = (await Sample.Open()).Store.Catalog;
        var cases = JsonSerializer.Deserialize<JsonElement>(System.IO.File.ReadAllText(Path.Combine(AppContext.BaseDirectory, "cases", "removals.json"))).GetProperty("cases").EnumerateArray().ToList();
        Assert.NotEmpty(cases);
        foreach (var c in cases)
        {
            string name = c.GetProperty("name").GetString()!;
            var removal = new ComponentRemoval(c.GetProperty("remove").GetString()!, c.GetProperty("section").GetString()!, c.GetProperty("config"), catalog);
            Assert.True(JsonNode.DeepEquals(JsonNode.Parse(c.GetProperty("ops").GetRawText()), removal.Ops), $"{name}: {removal.Ops}");
            Assert.Equal(c.GetProperty("places").EnumerateArray().Select(p => p.GetString()), removal.Places);
            Assert.Equal(c.GetProperty("says").GetString(), removal.Says);
        }
    }

    [Fact]
    public void KeepsAWrittenFilterApartFromPicks()
    {
        var pick = new GroupPick(["a"], NamePattern.Of("^HK"), NamePattern.Of(""), NodesOf);
        pick.Toggle("a", "US (1)");
        Assert.Equal((@"^HK|^(?:US \(1\))$", "^HK"), (pick.Include.Pattern, pick.Include.Custom));
        Assert.Null(pick.State("a"));
        Assert.Equal(["US (1)"], NamePattern.Of(pick.Include.Pattern).Names);
        Assert.Null(GroupPick.Passing(["x"], "(", ""));
    }

    // The first change to a provider's configuration

    /// <summary>Written after the takeover, a group would name the nodes the subscription has now, and get no new ones.</summary>
    [Fact]
    public async Task TheFirstChangeGoesWithTheTakeover()
    {
        var sample = await Sample.Open(SampleKernel.Managed);
        var store = sample.Store;
        object[] Written() => [.. sample.Asked.Where(a => a is Takeover or WritePatch)!];
        var draft = ComponentDraft.Of(store, store.Groups[0])!;
        draft.ToggleMember("block");
        var session = new EditSession(new(store), () => draft.Edit, () => draft.Problem, pause: Now);
        await session.Save();
        Assert.True(await session.Agree(), session.Error);
        var taken = Assert.IsType<Takeover>(Assert.Single(Written()));
        var op = Assert.Single(JsonNode.Parse(taken.Patch!)!.AsArray())!;
        Assert.Equal(("groups", draft.Name), ((string?)op["section"], (string?)op["name"]));
        Assert.Contains("block", ComponentChange.Texts(op["value"]!["members"]));
        // And from then on as in any file.
        var next = ComponentDraft.Of(store, draft.Name)!;
        next.ToggleMember("block");
        Assert.Null(await new EditDesk(store).Apply(next.Edit!, Life.Always, store.Config!.File.Path));
        Assert.IsType<WritePatch>(Written()[^1]);
    }

    [Theory]
    [InlineData("""{"op":"insert_rule","section":"rules","rule":0,"value":{"to":"x"}}""", """[{"to":"x"},{"to":"p"},{"to":"q"}]""", """[{"to":"p"},{"to":"q"}]""")]
    [InlineData("""{"op":"replace_rule","section":"rules","rule":0,"value":{"to":"x"}}""", """[{"to":"x"},{"to":"q"}]""", """[null,{"to":"q"}]""")]
    [InlineData("""{"op":"remove_rule","section":"rules","rule":1}""", """[{"to":"p"}]""", """[{"to":"p"},null]""")]
    public async Task ATemporaryRuleIsNotPartOfWhatTheProviderGave(string op, string now, string given)
    {
        var view = (await Sample.Open(SampleKernel.Managed)).Store.Config!;
        var overlay = new Overlay { Id = 1, CreatedAtMs = 0, Note = "", Ops = JsonSerializer.Deserialize<JsonElement>($"[{op}]") };
        var config = FieldText.Object(view.Config);
        config["rules"] = JsonNode.Parse(now);
        var file = Provided.In(view with { Config = JsonSerializer.SerializeToElement(config), Overlays = [overlay] }).File.Config;
        Assert.Equal(given, file.GetProperty("rules").GetRawText());
    }

    /// <summary>What the nodes page adds: the nodes of whatever comes, where the user picks them, and nothing else.</summary>
    [Theory]
    [InlineData(null)]
    [InlineData("机场A")]
    public async Task AddsNodesToAConfigurationThereIs(string? other)
    {
        var sample = await Sample.Open();
        var store = other is null ? sample.Store : new KernelStore(other, sample.Store);
        await store.LoadConfig();
        string name = other ?? store.Config!.File.Profile!;
        var before = store.Config!.Config;
        var model = new ImportModel(store, name);
        await model.Read("sub.skyline.example/api?token=REPLACE_ME");
        Assert.Equal(("导入为新配置", $"把节点加进「{name}」"), (new ImportModel(store).Heading, model.Heading));
        // A whole configuration: only its nodes, and nothing is kept before the user said so.
        Assert.Equal((null, false, true), (model.Error, model.Kept, model.Result!.Joins));
        int count = model.Result.Nodes.Count;
        Assert.True(count > 0 && model.Result.Left.All(l => l.What.StartsWith(Words.Node, StringComparison.Ordinal)));
        string group = model.Offered!;
        Assert.Contains(group, store.Choices);
        await model.KeepNodes(group);
        // A provider's asks first, as this makes it the user's own.
        if (other is not null) await model.KeepNodes(group, agreed: model.Question is not null);
        Assert.Equal((null, true, null, $"已把 {count} 个节点加进「{name}」"), (model.Error, model.Kept, model.Replaced, model.Said));
        var file = store.Config!.File.Config;
        var source = Find(file, "subscriptions", model.Source!)!.Value;
        Assert.Equal(("https://sub.skyline.example/api?token=REPLACE_ME", JsonValueKind.False), (DeviceShape.Text(source, "url"), source.GetProperty("create_group").ValueKind));
        if (other is null)
        {
            // They are there at once, and a press on one uses it in the group they went into.
            var nodes = new NodesModel(store) { Scope = new NodeScope.Source(model.Source!) };
            Assert.Equal((count, group), (nodes.Members.Count, nodes.Members.Select(nodes.ChoiceOf).Distinct().Single()));
        }
        Assert.Contains(model.Source, DeviceShape.List(Find(file, "groups", group)!.Value, "members").Select(m => DeviceShape.Text(m, "subscription")));
        Assert.Equal((before.GetProperty("rules").GetRawText(), DeviceShape.Text(before, "final")), (store.Config.Config.GetProperty("rules").GetRawText(), DeviceShape.Text(store.Config.Config, "final")));
        Assert.True(EditDesk.CanTakeBack(store, store.Config));
    }

    /// <summary>The provider the configuration follows keeps its name for its nodes: another subscription called the same gets the number.</summary>
    [Fact]
    public async Task ASubscriptionCalledLikeTheProviderGetsTheNumber()
    {
        var store = (await Sample.Open(SampleKernel.Managed)).Store;
        var model = new ImportModel(store, store.Config!.File.Profile);
        await model.Read("https://more.example.com/profile");
        await model.KeepNodes(model.Offered!);
        await model.KeepNodes(model.Offered!, agreed: true);
        var called = (await store.Connection.Call(Methods.ConfigImport, new ConfigImportInput { Url = "https://more.example.com/profile" })).Name;
        Assert.Equal((null, called == "示例机场" ? "示例机场 (2)" : null), (model.Error, model.Source));
    }

    [Fact]
    public async Task ASubscriptionThereAlreadyIsOnlyUpdated()
    {
        var sample = await Sample.Open();
        string there = sample.Store.Summary.Subscriptions[0], before = sample.Store.Config!.File.Text!;
        var nodes = new NodesModel(sample.Store);
        await Sample.Next(done => nodes.Changed += done, nodes.Open);
        ulong? at = nodes.Source(there)!.CurrentMs;
        var model = new ImportModel(sample.Store, "日常");
        await model.Read(DeviceShape.Text(Find(sample.Store.Config.File.Config, "subscriptions", there)!.Value, "url")!);
        await model.KeepNodes(model.Offered!);
        Assert.Equal((null, true, $"「{there}」已经在里面，更新好了", there), (model.Error, model.Kept, model.Said, model.Source));
        // The page that shows it says so too, without an event.
        nodes.Show(model);
        Assert.Equal(new NodeScope.Source(there), nodes.Scope);
        await Sample.Until(() => nodes.Source(there)!.CurrentMs != at);
        Assert.Equal(before, (await sample.Store.Connection.Call(Methods.ConfigGet)).File.Text);
    }

    /// <summary>As much as when the whole configuration comes from there.</summary>
    [Fact]
    public async Task TheProvidersOwnAddressIsOnlyUpdated()
    {
        var store = (await Sample.Open(SampleKernel.Managed)).Store;
        string before = store.Config!.File.Text!;
        var model = new ImportModel(store, store.Config.File.Profile);
        await model.Read(DeviceShape.Text(DeviceShape.Get(store.Config.File.Config, "managed")!.Value, "url")!);
        await model.KeepNodes(model.Offered!);
        Assert.Equal((null, true, null, "「示例机场」已经在里面，更新好了"), (model.Error, model.Kept, model.Question, model.Said));
        Assert.True(model.Provided && model.There && model.Source is null);
        Assert.Equal(before, (await store.Connection.Call(Methods.ConfigGet)).File.Text);
    }

    [Fact]
    public async Task TriesCleaningSteps()
    {
        var sample = await Sample.Open();
        var draft = SourceDraft.Of(sample.Store, sample.Store.Summary.Subscriptions[0])!;
        draft.Steps.Clear();
        draft.Steps.Add(new(CleaningStep.Kind.Dedupe));
        draft.Steps.Add(new(CleaningStep.Kind.Exclude) { Pattern = "倍率" });
        draft.Steps.Add(new(CleaningStep.Kind.Rename));
        Assert.Equal("有步骤没有填正则", draft.Problem);
        await draft.Preview(Now);
        // The unfinished step waits; the ones before it are tried.
        Assert.Equal(["去掉 1", "去掉 1"], draft.Effects.Select(CleaningStep.Said));
        draft.Steps[2].Renames[0] = ("^🇭🇰 ", "");
        await draft.Preview(Now);
        Assert.Equal("改了 3", CleaningStep.Said(draft.Effects[2]));
        await Saved(sample, () => draft.Edit, () => draft.Problem);
        Assert.Equal(3, SourceDraft.Of(sample.Store, draft.Name)!.Steps.Count);
    }

    [Fact]
    public async Task ARuleSetKeepsOnlyWhatItsKindHas()
    {
        var sample = await Sample.Open();
        var draft = RuleSetDraft.New(sample.Store);
        (draft["name"], draft["url"], draft["format"]) = ("trackers", "https://user:pass@example.com/trackers.txt", "mihomo-text");
        Assert.Equal("没有选条目类型", draft.Problem);
        draft["behavior"] = "domain";
        Assert.Equal("地址里不能带用户名和密码", draft.Problem);
        draft["url"] = "example.com/@a/trackers.txt";
        Assert.Null(draft.Problem);
        draft.IsRemote = false;
        Assert.Equal("没有文件", draft.Problem);
        draft["path"] = "trackers.txt";
        await Saved(sample, () => draft.Edit, () => draft.Problem);
        var kept = Find(await File(sample), "rule_sets", "trackers")!.Value;
        Assert.Equal(("local", (string?)null), (DeviceShape.Text(kept, "type"), DeviceShape.Text(kept, "url")));
    }

    [Fact]
    public async Task HoldsAChangeForAWhile()
    {
        var sample = await Sample.Open();
        var draft = ComponentDraft.NewGroup(sample.Store);
        draft.ToggleMember("direct");
        draft.Name = "spare";
        var session = new EditSession(new(sample.Store), () => draft.Edit, () => draft.Problem, pause: Now) { Life = Life.Hour };
        Assert.True(await session.Save(), session.Error);
        Assert.Contains("spare", sample.Store.Groups);
        Assert.Null(Find(await File(sample), "groups", "spare"));
        // What only a temporary change put there cannot go into the file.
        Assert.False(session.Desk.CanKeep(Removal.Of(sample.Store, "groups", "spare")));
    }

    [Fact]
    public async Task AsksBeforeAProvidersConfigurationBecomesTheUsersOwn()
    {
        var sample = await Sample.Open(SampleKernel.Managed);
        var desk = new EditDesk(sample.Store);
        Assert.True(desk.IsManaged);
        var draft = ComponentDraft.Of(sample.Store, sample.Store.Groups[0])!;
        draft.ToggleMember("block");
        var session = new EditSession(desk, () => draft.Edit, () => draft.Problem, pause: Now);
        string before = (await File(sample)).GetRawText();
        Assert.False(await session.Save());
        Assert.Equal(await desk.Consequence(draft.Edit!), session.Question);
        Assert.True(desk.IsManaged);
        session.Decline();
        Assert.Equal((null, true, true), (session.Question, desk.IsManaged, session.Ready));
        Assert.False(await session.Agree());
        await session.Save();
        Assert.True(await session.Agree(), session.Error);
        Assert.False(desk.IsManaged);
        Assert.Contains("block", ComponentChange.Texts(FieldText.Object(Find(await File(sample), "groups", draft.Name)!.Value)["members"]));
        // Asked about once: from now on it is a file like any other. And the way back leads to the provider.
        Assert.True(EditDesk.CanTakeBack(sample.Store, sample.Store.Config));
        await desk.TakeBack();
        Assert.Equal(before, (await File(sample)).GetRawText());
        Assert.True(desk.IsManaged);
    }

    [Fact]
    public async Task SaysWhenTheConfigurationMovedOn()
    {
        var sample = await Sample.Open();
        string group = sample.Store.Groups[0];
        ComponentDraft mine = ComponentDraft.Of(sample.Store, group)!, theirs = ComponentDraft.Of(sample.Store, group)!;
        mine.ToggleMember("block");
        theirs.ToggleMember("direct");
        var session = new EditSession(new(sample.Store), () => mine.Edit, () => mine.Problem, pause: Now);
        await Saved(sample, () => theirs.Edit);
        Assert.False(await session.Save());
        Assert.Equal("配置刚更新过，重新打开再改", session.Error);
    }

    // The text

    private static async Task<(Sample, ConfigModel)> Text()
    {
        var sample = await Sample.Open();
        var model = new ConfigModel(sample.Store);
        await Sample.Next(done => model.Changed += done, model.Open);
        return (sample, model);
    }

    [Fact]
    public async Task EditsTheTextWithItsComments()
    {
        var (sample, model) = await Text();
        var draft = new ConfigDraft(sample.Store, Now);
        draft.Follow(null, model.Path, model.Text!.Replace("\n", "\r\n"), false);
        Assert.False(draft.Dirty);
        // The file has the plain line ends, so its digest is that of the text it was read with.
        // As in a profile's folder, which the kernel reads rule sets from; it takes that folder only for files not in use.
        sample.Store.Info = sample.Store.Info! with { Profile = new() { BaseDir = "/rivulet", Name = "x", Path = model.Path! } };
        draft.Follow(null, model.Path, model.Text, false);
        draft.Edit(draft.Text.Replace("示例配置", "我的配置"));
        await draft.Check();
        Assert.True(draft.Ready, draft.Error);
        Assert.NotNull(draft.Plan);
        Assert.True(await draft.Save(), draft.Error);
        Assert.False(draft.Dirty);
        Assert.StartsWith("// 我的配置", (await sample.Store.Connection.Call(Methods.ConfigGet)).File.Text);
    }

    [Fact]
    public async Task PointsAtTheWrongLine()
    {
        var (sample, model) = await Text();
        var draft = new ConfigDraft(sample.Store, Now);
        draft.Follow(null, model.Path, model.Text, false);
        draft.Edit(draft.Text.Insert(draft.Text.IndexOf("\n  \"", StringComparison.Ordinal) + 1, "  oops\n"));
        await draft.Check();
        Assert.Equal([3], draft.Issues.Select(i => i.Line));
        Assert.False(draft.Ready);
        string final = $"\"final\": \"{DeviceShape.Text(model.Config, "final")}\"";
        draft.Discard();
        Assert.Contains(final, draft.Text);
        draft.Edit(draft.Text.Replace(final, "\"final\": \"nowhere\""));
        await draft.Check();
        Assert.Equal("final", draft.Issues[0].Path);
        Assert.Equal(draft.Text[..draft.Text.IndexOf("\"final\"", StringComparison.Ordinal)].Count(c => c == '\n') + 1, draft.Issues[0].Line);
    }

    [Fact]
    public async Task ShowsWhatWasSavedIntoAnotherConfiguration()
    {
        var (sample, model) = await Text();
        string other = model.Profiles.First(p => !p.Current && p.Source is null).Name;
        await Sample.Next(done => model.Changed += () => { if (model.LookedText is not null) done(); }, () => model.Look(other));
        model.Draft.Edit("{\"final\": \"direct\"} // mine\n");
        await model.Draft.Check();
        Assert.True(await model.Draft.Save(), model.Draft.Error);
        await Sample.Next(done => model.Changed += done, model.Load);
        Assert.Equal("{\"final\": \"direct\"} // mine\n", model.Draft.Text);
        Assert.False(model.Draft.Dirty);
    }

    [Fact]
    public async Task KeepsTypedTextWhenTheFileChanges()
    {
        var (sample, model) = await Text();
        var draft = new ConfigDraft(sample.Store, Now);
        draft.Follow(null, model.Path, model.Text, false);
        draft.Edit(draft.Text + "// mine");
        await draft.Check();
        draft.Follow(null, model.Path, "{}", false);
        Assert.Equal((true, false), (draft.Overtaken, draft.Ready));
        Assert.EndsWith("// mine", draft.Text);
        draft.Discard();
        draft.Follow(null, model.Path, "{}", false);
        Assert.Equal(("{}", false, false), (draft.Text, draft.Dirty, draft.Overtaken));
    }

    [Fact]
    public void TakesTypingBackAWordAtATime()
    {
        var history = new TextHistory();
        history.Reset("ab");
        foreach (string s in new[] { "axb", "axyb", "axy b", "axy zb" }) history.Record(s);
        Assert.Equal((2, 3), history.Record("axREPb"));
        Assert.Equal(("axy zb", 5), history.Undo());
        Assert.Equal("axyb", history.Undo()?.Text);
        Assert.Equal("ab", history.Undo()?.Text);
        Assert.Null(history.Undo());
        Assert.Equal(("axyb", 3), history.Redo());
        history.Record("axyb!");
        Assert.False(history.CanRedo);
    }
}
