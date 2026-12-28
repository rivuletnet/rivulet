using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

/// <summary>A rule's details beside the list: looking changes nothing, nothing is lost or kept unasked, and what is done can be taken back.</summary>
[Collection("clock")]
public class RuleDetailsTests
{
    private static JsonElement Json(string text) => JsonDocument.Parse(text).RootElement;
    private static Task<(Sample Sample, RulesModel Model)> Open(string scene = "usual") => RuleLayoutTests.Open(scene);
    private static string File(Sample sample) => RuleLayoutTests.File(sample);
    private static int Writes(Sample sample) => sample.Asked.Count(a => a is WritePatch or NewOverlay or RemoveOverlay);
    private static string? To(RulesModel model, int i) => DeviceShape.Text(model.Rules[i].Rule, "to");

    [Fact]
    public void ConditionsOfWhichAnyIsEnoughAreEdited()
    {
        var any = Json("""{"any":[{"domain":"a.example"},{"not":{"port":53}}],"to":"direct"}""");
        var draft = new RuleDraft(any);
        Assert.Equal((true, 2, 0), (draft.Either, draft.Rows.Count, draft.Extra.Count));
        Assert.Equal(any.GetRawText(), draft.Rule.GetRawText());
        draft.Name = "both";
        Assert.Equal("""{"any":[{"domain":"a.example"},{"not":{"port":53}}],"to":"direct","name":"both"}""", draft.Rule.GetRawText());
        draft.Either = false;
        Assert.Equal("""{"to":"direct","name":"both","domain":["a.example"],"not":{"port":[53]}}""", draft.Rule.GetRawText());
        // What the rows have no place for is kept as it is.
        var deeper = Json("""{"any":[{"domain":"a.example","port":1}],"to":"direct"}""");
        Assert.Equal(["any"], new RuleDraft(deeper).Extra);
        Assert.Equal(deeper.GetRawText(), new RuleDraft(deeper).Rule.GetRawText());
        var all = Json("""{"all":[{"network":["udp"]},{"port":[53]}],"to":"direct"}""");
        Assert.Equal((false, 2, 0), (new RuleDraft(all).Either, new RuleDraft(all).Rows.Count, new RuleDraft(all).Extra.Count));
        Assert.Equal(all.GetRawText(), new RuleDraft(all).Rule.GetRawText());
    }

    [Fact]
    public void WhatIsNotChangedStaysAsItIsWritten()
    {
        var draft = new RuleDraft(Json("""{"domain":"localhost","port":[80],"not":{"process_name":"a"},"resolve":false,"action":"reject","method":"reset"}"""));
        Assert.Equal("""{"domain":"localhost","port":[80],"not":{"process_name":"a"},"resolve":false,"action":"reject","method":"reset"}""", draft.Rule.GetRawText());
        draft.Rows[0].Text = "localhost, example.com";
        Assert.Equal("""{"domain":["localhost","example.com"],"port":[80],"not":{"process_name":"a"},"resolve":false,"action":"reject","method":"reset"}""", draft.Rule.GetRawText());
        (draft.Reject, draft.Outbound) = (false, "direct");
        Assert.Equal("""{"domain":["localhost","example.com"],"port":[80],"not":{"process_name":"a"},"resolve":false,"to":"direct"}""", draft.Rule.GetRawText());
    }

    [Fact]
    public async Task LookingChangesNothingAndNeverAsks()
    {
        var (sample, model) = await Open("many");
        int asked = 0;
        model.Asking += () => asked++;
        for (int i = 0; i < model.Rules.Count; i++)
        {
            model.Show(i);
            Assert.Equal((i, false), (model.Editing!.Of!.Index, model.Unsaved));
        }
        Assert.Equal(301, model.Rules.Count);
        await Sample.Until(() => model.Recent is not null);
        // The next one has them at once.
        model.Show(3);
        Assert.NotNull(model.Recent);
        model.Shut();
        Assert.Equal((null, 0, 0), (model.Editing, asked, Writes(sample)));
        model.Close();
    }

    [Fact]
    public async Task AChangeWaitsAndTakenBackByHandIsNone()
    {
        var (sample, model) = await Open();
        model.Show(3);
        var e = model.Editing!;
        (e.Draft.Name, e.Draft.Outbound) = ("公司", "proxy");
        model.Touch();
        Assert.True(model.Unsaved);
        await Sample.Until(() => e.Session.Route is not null);
        model.Discard();
        Assert.Equal(("公司网站", "direct", false, true), (e.Draft.Name, e.Draft.Outbound, model.Unsaved, model.Restored));
        e.Draft.Name = "公司";
        model.Touch();
        Assert.Equal((true, false), (model.Unsaved, model.Restored));
        e.Draft.Name = "公司网站";
        model.Touch();
        Assert.Equal((false, 0), (model.Unsaved, Writes(sample)));
        model.Close();
    }

    /// <summary>What is taken back here was not changed elsewhere: what is typed meanwhile goes on from what the rule is then.</summary>
    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task WhatIsChangedWhileASaveIsTakenBackIsKept(bool before)
    {
        var (sample, model) = await Open();
        string file = File(sample), was = To(model, 3)!;
        model.Show(3);
        model.Editing!.Draft.Outbound = was == "direct" ? "proxy" : "direct";
        model.Touch();
        Assert.True(await model.Save(Life.Always));
        sample.Late = "config.write";
        void Type()
        {
            model.Editing!.Draft.Comment = "常用";
            model.Touch();
        }
        if (before) Type();
        var undo = model.Undo();
        if (!before) Type();
        await undo;
        Assert.Equal((file, was, "常用", was, true), (File(sample), To(model, 3), model.Editing!.Draft.Comment, model.Editing.Draft.Outbound, model.Unsaved));
        Assert.Equal((null, false, true), (model.Problem(model.Editing), model.Editing.Stale, model.Savable(model.Editing)));
        Assert.True(await model.Save(Life.Always));
        Assert.Equal((was, "常用"), (To(model, 3), model.Layout.Comment(3)));
        model.Close();
    }

    [Fact]
    public async Task ARuleTakenBackWhileItIsChangedIsGoneAndNotChangedElsewhere()
    {
        var (_, model) = await Open();
        model.Show(3);
        Assert.True(await model.Delete(model.Rules[2], true));
        await model.Undo();
        model.Editing!.Draft.Name = "x";
        model.Touch();
        Assert.True(await model.Delete(model.Rules[model.Editing.Of!.Index], true));
        Assert.Equal("这条规则已经不在了", model.Problem(model.Editing));
        model.Close();
    }

    [Fact]
    public async Task WhatIsTypedWhileItIsSavedIsNotSavedYet()
    {
        var (sample, model) = await Open();
        model.Show(3);
        model.Editing!.Draft.Name = "一";
        model.Touch();
        sample.Late = "config.write";
        var save = model.Save(Life.Always);
        model.Editing.Draft.Name = "一二";
        model.Touch();
        Assert.True(await save);
        Assert.Equal(("一", "一二", true), (RuleText.Name(model.Rules[3].Rule), model.Editing.Draft.Name, model.Unsaved));
        model.Close();
    }

    [Fact]
    public async Task TakenBackTwiceIsTakenBackOnce()
    {
        var (sample, model) = await Open();
        Assert.True(await model.Turn(model.Rules[3], false));
        var done = model.Last!;
        sample.Late = "config.write";
        await Task.WhenAll(model.Undo(done), model.Undo(done));
        Assert.Null(sample.Store.ActionError);
        model.Close();
    }

    [Fact]
    public async Task ARuleKeepsItsCountWhileItsNameIsSavedAndTakenBack()
    {
        var (sample, model) = await Open();
        ulong? Now() => model.Shown.First(r => r.Place == 2 && r.Origin is not null).Hits;
        var had = Now();
        Assert.True(had > 0);
        List<ulong?> seen = [];
        model.Changed += () => seen.Add(Now());
        // The counts are there before the rules they are of.
        sample.Late = "config.get";
        async Task Applied(Action change, string? name)
        {
            int written = sample.Asked.Count(a => a is WritePatch);
            change();
            await Sample.Until(() => sample.Asked.Count(a => a is WritePatch) > written);
            await Task.Delay(10);
            sample.Tell(new Notice.ConfigApplied { Generation = 0, Data = new() { Generation = 0, Source = HistorySource.Write, Actor = KernelStore.Actor } });
            await Sample.Until(() => RuleText.Name(model.Rules[2].Rule) == name);
            await Task.Delay(150);
        }
        model.Show(2);
        model.Editing!.Draft.Name = "国内";
        model.Touch();
        await Applied(() => _ = model.Save(Life.Always), "国内");
        await Applied(() => _ = model.Undo(), null);
        Assert.Equal($"{had}", string.Join(" ", seen.Distinct()));
        model.Close();
    }

    [Theory]
    [InlineData("another")]
    [InlineData("shut")]
    [InlineData("page")]
    public async Task LeavingAsksOnce(string way)
    {
        var (sample, model) = await Open();
        int asked = 0;
        bool left = false;
        model.Asking += () => asked++;
        void Go()
        {
            if (way == "another") model.Show(4); else if (way == "shut") model.Shut(); else model.Leave(() => left = true);
        }
        bool Gone() => way switch { "another" => model.Editing?.Of?.Index == 4, "shut" => model.Editing is null, _ => left };
        void Rename()
        {
            model.Show(3);
            model.Editing!.Draft.Name = "公司的站";
            model.Touch();
        }
        Rename();
        Go();
        Go();
        Assert.Equal((1, false, "「公司网站」有改动，还没保存"), (asked, Gone(), model.Question));
        model.Stay();
        Assert.Equal((false, "公司的站"), (Gone(), model.Editing!.Draft.Name));
        Go();
        model.GiveUp();
        Assert.Equal((2, true, false, 0), (asked, Gone(), model.Unsaved, Writes(sample)));
        // Once more, saved this time.
        left = false;
        Rename();
        Go();
        await model.Keep();
        Assert.Equal((true, "公司的站", 1), (Gone(), RuleText.Name(model.Rules[3].Rule), Writes(sample)));
        // Where it cannot be saved, it stays.
        model.Show(3);
        model.Editing!.Draft.Rows[0].Text = "changed.example";
        model.Touch();
        left = false;
        sample.Refuses = p => p is WritePatch ? "no" : null;
        Go();
        await model.Keep();
        Assert.Equal((false, 3), (Gone(), model.Editing!.Of!.Index));
        Assert.NotNull(model.Editing.Error);
        model.Close();
    }

    [Fact]
    public async Task SavedItStaysOpenAndCanBeTakenBackToTheByte()
    {
        var (sample, model) = await Open("notes");
        string before = File(sample);
        model.Show(1);
        var e = model.Editing!;
        Assert.Equal("打印机", e.Draft.Comment);
        (e.Draft.Outbound, e.Draft.Comment) = ("proxy", "打印机在楼下");
        model.Touch();
        Assert.True(await model.Save(Life.Always));
        Assert.Equal(("proxy", "打印机在楼下", "已保存", 1, false), (To(model, 1), model.Layout.Comment(1), model.Last!.Text, model.Editing!.Of!.Index, model.Unsaved));
        await model.Undo();
        Assert.Equal((before, "direct", "打印机", false), (File(sample), model.Editing!.Draft.Outbound, model.Editing.Draft.Comment, model.Unsaved));
        // Only the comment: the rule is written as it is, and only the file can have it.
        model.Editing.Draft.Comment = "";
        model.Touch();
        Assert.False(model.Passing(model.Editing));
        Assert.True(await model.Save(Life.Always));
        Assert.Null(model.Layout.Comment(1));
        Assert.Contains("\"comment\":\"\"", sample.Asked.OfType<WritePatch>().Last(w => w.Patch is not null).Patch);
        await model.Undo();
        Assert.Equal(before, File(sample));
        model.Close();
    }

    [Fact]
    public async Task WhatIsDoneAtOnceCanBeTakenBack()
    {
        var (sample, model) = await Open("notes");
        string before = File(sample);
        Assert.True(await model.Turn(model.Rules[3], false));
        Assert.Equal((true, "已停用"), (RuleText.Disabled(model.Rules[3].Rule), model.Last!.Text));
        await model.Undo();
        Assert.Equal(before, File(sample));
        Assert.True(await model.Delete(model.Rules[2], true));
        Assert.Equal((8, "已删除", "广告"), (model.Rules.Count, model.Last!.Text, model.Layout.Over(2)!.Above));
        await model.Undo();
        Assert.Equal((9, before), (model.Rules.Count, File(sample)));
        Assert.True(await model.Delete(model.Rules[2], false));
        Assert.Equal((8, before), (model.Rules.Count, File(sample)));
        await model.Undo();
        Assert.Equal(9, model.Rules.Count);
        model.Close();
    }

    /// <summary>Someone else's change after it would be taken back with it.</summary>
    [Fact]
    public async Task WhatOthersDidSinceIsNotTakenBack()
    {
        var (sample, model) = await Open();
        Assert.True(await model.Turn(model.Rules[3], false));
        await sample.Kernel.Call(Methods.ConfigWrite, new WritePatch { Actor = "agent", Patch = """[{"op":"remove_rule","section":"rules","rule":0}]""" });
        await sample.Store.LoadConfig();
        await model.Undo();
        Assert.Equal("没有撤销：之后又有别的改动", sample.Store.ActionError);
        Assert.Equal((6, true), (model.Rules.Count, RuleText.Disabled(model.Rules[2].Rule)));
        model.Close();
    }

    [Fact]
    public async Task ATemporaryRuleEndsLastsLongerOrStays()
    {
        var (sample, model) = await Open("temporary");
        string before = File(sample);
        int at = model.Rules.ToList().FindIndex(r => r.Overlay is not null);
        ulong end = model.Rules[at].Overlay!.ExpiresAtMs!.Value;
        model.Show(at);
        model.Editing!.Draft.Lasts = Life.Day;
        model.Touch();
        Assert.True(await model.Save(Life.Always));
        Assert.True(model.Rules[at].Overlay!.ExpiresAtMs > end + 80_000_000);
        Assert.Equal((at, false), (model.Editing!.Of!.Index, model.Unsaved));
        await model.Undo();
        Assert.InRange(model.Rules[at].Overlay!.ExpiresAtMs!.Value, end - 5_000, end + 5_000);
        await model.End(model.Rules[at]);
        Assert.Equal((7, null, "找回"), (model.Rules.Count, model.Editing, model.Last!.Act));
        await model.Undo();
        Assert.Equal(8, model.Rules.Count);
        model.Show(at);
        Assert.True(model.CanKeep(model.Rules[at]));
        model.Editing!.Draft.Lasts = Life.Always;
        model.Touch();
        Assert.True(await model.Save(Life.Always));
        Assert.Equal((at, null, 8), (model.Rules[at].FileIndex, model.Rules[at].Overlay, model.Rules.Count));
        await model.Undo();
        Assert.Equal((before, 8), (File(sample), model.Rules.Count));
        Assert.NotNull(model.Rules[at].Overlay);
        model.Close();
    }

    /// <summary>A rule changed for a while stands in for the file's; kept, it takes that one's place and is not there twice.</summary>
    [Fact]
    public async Task AChangeForAWhileIsKeptInItsPlace()
    {
        var (sample, model) = await Open("notes");
        string before = File(sample);
        model.Show(3);
        model.Editing!.Draft.Outbound = "direct";
        model.Editing.Draft.Reject = false;
        model.Touch();
        Assert.True(await model.Save(Life.Hour));
        Assert.Equal((before, 9), (File(sample), model.Rules.Count));
        Assert.NotNull(model.Rules[3].Overlay);
        model.Editing!.Draft.Lasts = Life.Always;
        model.Touch();
        Assert.True(await model.Save(Life.Always));
        Assert.Equal((9, 3, "direct", "误伤过天气图标"), (model.Rules.Count, model.Rules[3].FileIndex, To(model, 3), model.Layout.Comment(3)));
        await model.Undo();
        Assert.Equal((before, 9), (File(sample), model.Rules.Count));
        model.Close();
    }

    [Fact]
    public async Task ANewRuleTakesOnlyWhatItIsAbout()
    {
        var (sample, model) = await Open();
        string before = File(sample);
        model.Add();
        Assert.False(model.Unsaved);
        model.Type("https://news.example.com/a?b=1，10.0.0.8");
        Assert.True(model.Unsaved);
        Assert.Equal([("domain_suffix", "news.example.com"), ("ip_cidr", "10.0.0.8/32")], model.Editing!.Draft.Rows.Select(r => (r.Field, r.Text)));
        // Both hold for no connection: any of them is enough.
        Assert.True(model.Editing.Draft.Either);
        await Sample.Until(() => model.Editing.Adding!.Natural == 3);
        // The rule is placed without a word to DNS of what is typed.
        Assert.DoesNotContain(sample.Asked.OfType<Explain.Destination>(), e => e.Resolve == true);
        model.Editing.Draft.Outbound = "proxy";
        model.Touch();
        Assert.True(await model.Save(Life.Always));
        Assert.Equal((8, "proxy", 3, "已添加"), (model.Rules.Count, To(model, 3), model.Editing!.Of!.Index, model.Last!.Text));
        await model.Undo();
        Assert.Equal((7, null, before), (model.Rules.Count, model.Editing, File(sample)));
        model.Close();
    }

    [Fact]
    public async Task ARuleIsAddedWhereItIsAskedFor()
    {
        var (_, model) = await Open();
        // Under the last of the block, not into the next.
        model.Add(5, under: true);
        model.Type("shop.example");
        await Task.Delay(300);
        Assert.True(await model.Save(Life.Always));
        Assert.Equal((5, 2, 5), (model.Editing!.Of!.Index, model.Layout.Around(5)!.Value.First, model.Layout.Around(5)!.Value.Last));
        model.Close();
    }

    [Fact]
    public async Task WhatWasLookedUpGoesElsewhereInOneStep()
    {
        var (_, model) = await Open();
        model.Search = "www.example.com";
        await model.Ask();
        model.AddDestination();
        Assert.Equal((RuleAbout.Other, 3, "domain", "www.example.com"), (model.Editing!.Adding!.About, model.Editing.At, model.Editing.Draft.Rows[0].Field, model.Editing.Draft.Rows[0].Text));
        // It can be added as it is, and nothing is asked when it is not.
        Assert.Equal((true, false), (model.Savable(model.Editing), model.Unsaved));
        model.Close();
    }

    [Fact]
    public async Task ChoicesComeFromTheLatestConnectionsAndThisComputer()
    {
        var (_, model) = await Open();
        model.Programs = () => Task.FromResult<IReadOnlyList<AppFound>>([new("记事本", "Notepad.exe", @"C:\Windows\notepad.exe", true), new("画图", "mspaint.exe", @"C:\Windows\mspaint.exe", false)]);
        model.Add();
        await Sample.Until(() => model.Editing!.Adding is { Sites.Count: > 0, Running.Count: > 0 });
        var adding = model.Editing!.Adding!;
        model.Choose(adding.Sites![0]);
        Assert.Equal(("domain_suffix", adding.Sites[0].Value, adding.Sites[0].Taken ?? 7), (model.Editing.Draft.Rows[0].Field, model.Editing.Draft.Rows[0].Text, model.Editing.At));
        model.Choose(RuleAbout.App);
        Assert.False(model.Savable(model.Editing));
        Assert.Equal(("记事本", "画图"), (adding.Running[0].Title, adding.Installed[0].Title));
        model.Choose(adding.Running[0]);
        Assert.Equal(("process_name", "Notepad.exe"), (model.Editing.Draft.Rows[0].Field, model.Editing.Draft.Rows[0].Text));
        model.Choose(RuleAbout.Protocol);
        Assert.Empty(model.Editing.Draft.Rows);
        model.Choose(KnownProtocol.All[2][0]);
        Assert.Equal(("port", "22", "端口 22"), (model.Editing.Draft.Rows[0].Field, model.Editing.Draft.Rows[0].Text, adding.Protocol!.Detail));
        // The other conditions begin with what is there, and an empty one is nothing to ask about.
        model.Choose(RuleAbout.Other);
        Assert.Equal(("port", "22", true), (model.Editing.Draft.Rows[0].Field, model.Editing.Draft.Rows[0].Text, model.Unsaved));
        model.Choose(RuleAbout.RuleSet);
        model.Choose(RuleAbout.Other);
        Assert.Equal(("domain_suffix", "", false), (model.Editing.Draft.Rows[0].Field, model.Editing.Draft.Rows[0].Text, model.Unsaved));
        model.Close();
    }

    /// <summary>Someone else's change of another rule leaves the one being edited as it is typed; of the same one, it is said.</summary>
    [Fact]
    public async Task EditingGoesOnWhileOthersChangeOtherRules()
    {
        var (sample, model) = await Open();
        async Task Others(string patch)
        {
            await sample.Kernel.Call(Methods.ConfigWrite, new WritePatch { Actor = "agent", Patch = patch });
            await sample.Store.LoadConfig();
        }
        model.Show(3);
        model.Editing!.Draft.Name = "公司的站";
        model.Touch();
        await Others("""[{"op":"remove_rule","section":"rules","rule":0}]""");
        Assert.Equal((2, "公司的站", null), (model.Editing.Of!.Index, model.Editing.Draft.Name, model.Problem(model.Editing)));
        Assert.True(await model.Save(Life.Always));
        Assert.Equal("公司的站", RuleText.Name(model.Rules[2].Rule));
        model.Editing.Draft.Name = "又改";
        model.Touch();
        await Others("""[{"op":"replace_rule","section":"rules","rule":2,"value":{"name":"公司的站","domain":["other.example"],"to":"direct"}}]""");
        Assert.NotNull(model.Problem(model.Editing));
        model.Discard();
        Assert.Equal(("公司的站", "other.example"), (model.Editing!.Draft.Name, model.Editing.Draft.Rows[0].Text));
        model.Close();
    }

    [Fact]
    public async Task ARuleThatTakesEverythingIsAskedAbout()
    {
        var (sample, model) = await Open();
        model.Show(3);
        model.Editing!.Draft.Rows.Clear();
        model.Touch();
        model.TakingAll = () => Task.FromResult(false);
        Assert.False(await model.Save(Life.Always));
        Assert.Equal((0, true), (Writes(sample), model.Unsaved));
        model.TakingAll = () => Task.FromResult(true);
        Assert.True(await model.Save(Life.Always));
        model.Close();
    }

    [Fact]
    public async Task AProvidersConfigurationIsAskedAboutFirst()
    {
        var sample = await Sample.Open("managed");
        var model = new RulesModel(sample.Store);
        model.Open();
        await Sample.Until(() => model.Rules.Count > 0);
        var first = model.Rules[0].Rule;
        int asked = 0;
        model.Owning = _ => Task.FromResult(++asked > 2);
        Assert.False(await model.Turn(model.Rules[0], false));
        model.Show(0);
        model.Editing!.Draft.Name = "视频";
        model.Touch();
        Assert.False(await model.Save(Life.Always));
        Assert.Equal((2, true, 0), (asked, model.Unsaved, sample.Asked.Count(a => a is Takeover)));
        Assert.True(await model.Save(Life.Always));
        Assert.Equal((3, 1, "视频"), (asked, sample.Asked.Count(a => a is Takeover), RuleText.Name(model.Rules[0].Rule)));
        await model.Undo();
        Assert.True(JsonElement.DeepEquals(first, model.Rules[0].Rule));
        model.Close();
    }

    [Fact]
    public async Task WithTheLastChangeGoneItFollowsItsProviderAgain()
    {
        var sample = await Sample.Open("managed");
        var model = new RulesModel(sample.Store) { Owning = _ => Task.FromResult(true) };
        model.Open();
        await Sample.Until(() => model.Rules.Count > 1);
        var said = new List<string>();
        model.Did += done => said.Add(done.Text);
        var desk = new EditDesk(sample.Store);
        var first = model.Rules[0].Rule;
        foreach (string to in new[] { "direct", "block" })
        {
            Assert.True(await desk.Run(model.Add(0, Json($$"""{"domain":"{{to}}.example","to":"{{to}}"}"""))));
            await Sample.Until(() => To(model, 0) == to);
        }
        Assert.True(await model.Delete(model.Rules[0], true));
        Assert.Equal((false, "direct"), (desk.IsManaged, To(model, 0)));
        string own = File(sample);
        Assert.True(await model.Delete(model.Rules[0], true));
        Assert.True(desk.IsManaged);
        Assert.True(JsonElement.DeepEquals(first, model.Rules[0].Rule));
        Assert.Equal(["已删除", "已删除 · 已改回跟随机场"], said);
        // The way back leads to the user's own again.
        await model.Undo();
        Assert.Null(sample.Store.ActionError);
        Assert.Equal((false, own, "direct"), (desk.IsManaged, File(sample), To(model, 0)));
        model.Close();
    }

    /// <summary>What the kernel finds wrong is told by place, and the list may still be the one before when it comes.</summary>
    [Fact]
    public async Task ATroubleStaysWithItsRule()
    {
        var sample = await Sample.Open();
        var model = new RulesModel(sample.Store);
        model.Open();
        int? Troubled() => model.Shown.FirstOrDefault(r => r.Trouble is not null)?.Place;
        await Sample.Until(() => Troubled() == 8);
        sample.Late = Methods.ConfigGet.Name;
        var made = await sample.Store.Connection.Call(Methods.ConfigWrite, new WritePatch { Actor = "x", Patch = """[{"op":"remove_rule","section":"rules","rule":0}]""" });
        sample.Tell(new Notice.ConfigApplied { Generation = made.Generation, Data = new() { Generation = made.Generation, Source = HistorySource.Write } });
        await sample.Store.LoadConfig();
        await Sample.Until(() => model.Rules.Count == 9 && Troubled() is not null);
        await Task.Delay(100);
        Assert.Equal(7, Troubled());
        model.Close();
    }

    [Fact]
    public async Task ARuleSetIsChangedLikeARule()
    {
        var (sample, model) = await Open();
        string before = File(sample);
        int asked = 0;
        model.Asking += () => asked++;
        model.ShowSet("cn");
        Assert.Equal(("远程 · 域名 · 12,480 条", false), (RuleSetText.Line(model.AllSets[0]), model.Unsaved));
        model.SetEditing!.Draft["url"] = "https://example.org/cn.srs";
        model.Touch();
        model.ShowSet("ads");
        Assert.Equal((1, "「cn」有改动，还没保存"), (asked, model.Question));
        await model.Keep();
        Assert.Equal(("ads", "已保存"), (model.SetEditing!.Name, model.Last!.Text));
        Assert.Contains("https://example.org/cn.srs", File(sample));
        await model.Undo();
        Assert.Equal(before, File(sample));
        model.ShowSet(null);
        Assert.False(model.Unsaved);
        Assert.StartsWith("更新失败：", RuleSetText.Updated(model.AllSets[3], Clock.Now), StringComparison.Ordinal);
        model.Close();
    }

    [Fact]
    public async Task ARuleSetOfAFollowedConfigurationIsShown()
    {
        var sample = await Sample.Open("followed");
        var model = new RulesModel(sample.Store);
        model.Open();
        await Sample.Until(() => model.AllSets.Count > 0);
        Assert.False(model.Writes);
        model.ShowSet("cn");
        var set = model.SetEditing!;
        Assert.Equal((null, null, false), (set.Session.Error, set.Draft.Problem, model.Unsaved));
        Assert.Equal([("地址", "https://example.com/rules/cn.srs"), ("格式", "sing-box · SRS"), ("更新间隔", "24h"), ("下载出口", "按规则")], set.Draft.Facts);
        set.Draft["update_interval"] = "";
        Assert.Contains(("更新间隔", "默认 1 天"), set.Draft.Facts);
        // The words of the fields where something is set.
        (set.Draft["format"], set.Draft["behavior"], set.Draft["update_interval"], set.Draft["download_detour"]) = ("mihomo-mrs", "ipcidr", "6h", "direct");
        Assert.Equal(["Mihomo · MRS", "IP 段", "6 小时", sample.Store.Summary.Label("direct")], set.Draft.Facts.Skip(1).Select(f => f.Value));
        set.Draft.IsRemote = false;
        set.Draft["path"] = "cn.mrs";
        Assert.Equal([("文件", "cn.mrs"), ("格式", "Mihomo · MRS"), ("条目类型", "IP 段")], set.Draft.Facts);
        model.Close();
    }
}
