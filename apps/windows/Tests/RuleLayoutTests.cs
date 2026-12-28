using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

/// <summary>What is written around rules: where a dragged one lands, that lines stay the same lines, and that a comment is changed only when it is saved.</summary>
[Collection("clock")]
public class RuleLayoutTests
{
    // Rules 0 and 1 under a title, 2 and 3 after a space, 4 with a line below it.
    private static readonly RuleLayout Layout = new(5, [new() { Above = "一", First = 0 }, new() { First = 2, Spaced = true }, new() { Above = "三", Below = "完", First = 4, Spaced = true }], []);

    [Fact]
    public void ADropBetweenTwoBlocksJoinsTheOneItIsNextTo()
    {
        // title 0 1 space 2 3 space+title 4 below
        Assert.Equal(9, Layout.Lines.Count);
        Assert.Equal(new(1, true), Layout.Dropped(0, 2));
        Assert.Equal(new(1, false), Layout.Dropped(0, 3));
        Assert.Equal(new(2, true), Layout.Dropped(4, 3));
        Assert.Equal(new(2, false), Layout.Dropped(4, 4));
        // Over the first title is under it.
        Assert.Equal(new(0, false), Layout.Dropped(2, 0));
        Assert.Equal(new(0, false), Layout.Dropped(2, 1));
        Assert.Equal(new(4, true), Layout.Dropped(0, 8));
    }

    [Fact]
    public void ADropWhereItIsIsNone()
    {
        Assert.Null(Layout.Dropped(1, 2));
        Assert.Equal(new(1, false), Layout.Dropped(1, 3));
        Assert.Equal(new(2, true), Layout.Dropped(2, 3));
        Assert.Null(Layout.Dropped(2, 4));
        var bare = new RuleLayout(3, [], []);
        Assert.Null(bare.Dropped(1, 1));
        Assert.Equal(new(2, true), bare.Dropped(0, 2));
        Assert.Equal(new(0, false), bare.Dropped(2, 0));
    }

    [Fact]
    public void AStepGoesPastARuleOrIntoTheNextBlock()
    {
        Assert.Null(Layout.Step(0, -1));
        Assert.Equal(new(1, true), Layout.Step(0, 1));
        Assert.Equal(new(1, false), Layout.Step(1, 1));
        Assert.Equal(new(2, true), Layout.Step(2, -1));
        Assert.Null(Layout.Step(4, 1));
        // The lines say the same afterwards as if it had been dropped there.
        Assert.Equal([1, 1, 0], [Layout.Moving(0, new(1, true)).Lines[1].Rule is 0 ? 1 : 0, Layout.Moving(0, new(1, true)).Ids[0], Layout.Moving(0, new(1, true)).Ids[1]]);
    }

    /// <summary>Any other rule keeps what is above and below it.</summary>
    [Fact]
    public void OnlySomeCanStandApart()
    {
        Assert.True(Layout.Parts(0, 1) && Layout.Parts(1, 1) && !Layout.Parts(0, 0));
        Assert.True(Layout.Parts(2, 2) && Layout.Parts(3, 3) && Layout.Parts(2, 3) && Layout.Parts(0, 3) && Layout.Parts(1, 2));
        Assert.True(Layout.Parts(4, 4) && !Layout.Parts(3, 4));
        var tail = new RuleLayout(4, [new() { Below = "完", First = 0 }], []);
        Assert.True(tail.Parts(0, 1) && tail.Parts(0, 3) && !tail.Parts(2, 3) && !tail.Parts(1, 2));
    }

    /// <summary>Only what a pair of backticks is around is code; every other mark stays as it was written.</summary>
    [Theory]
    [InlineData("`rivulet mode direct`：全部直连", "<rivulet mode direct>|：全部直连")]
    [InlineData("先 `a` 再 `b`", "先 |<a>| 再 |<b>")]
    [InlineData("只有一个 ` 的", "只有一个 ` 的")]
    [InlineData("`a` 和 `", "<a>| 和 `")]
    [InlineData("空的 `` 和 ` ` 再 `a`", "空的 `` 和 ` ` 再 |<a>")]
    [InlineData("**粗** [链接](x) ``", "**粗** [链接](x) ``")]
    [InlineData("```sh", "```sh")]
    [InlineData("", "")]
    public void WhatBackticksAreAroundIsCode(string text, string pieces) =>
        Assert.Equal(pieces, string.Join('|', RuleLayout.Pieces(text).Select(p => p.Code ? $"<{p.Text}>" : p.Text)));

    internal static async Task<(Sample Sample, RulesModel Model)> Open(string scene)
    {
        var sample = await Sample.Open("rules-" + scene);
        var model = new RulesModel(sample.Store);
        model.Open();
        await Sample.Until(() => model.Rules.Count > 0 && model.Rules.All(r => model.About(r).Hit is not null) && model.AllSets.Count == 5);
        return (sample, model);
    }

    internal static string File(Sample sample) => sample.Store.Config!.File.Text!;
    private static int Writes(Sample sample) => sample.Asked.Count(a => a is WritePatch or NewOverlay or RemoveOverlay);

    [Fact]
    public async Task CommentsStandWhereTheyAreWritten()
    {
        var (_, model) = await Open("notes");
        var lines = model.Layout.Lines;
        Assert.Equal([new(0, Above: "局域网和本机，不走代理"), null, null, new(2, Spaced: true, Above: "广告")], lines.Take(4).Select(l => l.Seam));
        Assert.Equal([null, new(6, Above: "公司，要先连 VPN"), null, null, new(8, "以上每月看一次", true), null], lines.TakeLast(6).Select(l => l.Seam));
        // The title of several rules is none's own.
        Assert.Null(model.Layout.Comment(0));
        Assert.Equal([null, "打印机", "远程 · 域名", "域名关键字 tracker", "远程 · 域名", "远程 · IP", null, null, null],
            model.Shown.Where(r => r.Origin is not null).Select(r => RuleText.Second(r.Origin!.Rule, r.Beside, model.AllSets)));
        Assert.Equal("域名后缀 corp.example.com 或 IP 段 10.20.0.0/16", RuleText.Title(model.Rules[6].Rule));
        // A comment goes with the rules it is written for, and all others are parted.
        IEnumerable<int> Those(Func<RuleRow, bool> which) => model.Shown.Where(r => r.Origin is not null && which(r)).Select(r => r.Origin!.Index);
        Assert.Equal([0, 2, 4, 6], Those(r => r.Over));
        Assert.Equal([7], Those(r => r.Under));
        Assert.Equal([0, 1, 2, 3, 4, 5, 6, 8], Those(r => r.Parted));
        // Also one that is only being written.
        model.Note(NoteSide.Above, 8);
        Assert.Equal([0, 2, 4, 6, 8], Those(r => r.Over));
        model.DiscardNote();
        Assert.Equal((3, 1, 9), (model.Layout.Lines[4].Rule is 2 ? 3 : 0, model.Shown.Count(r => r.IsDefault), model.Rules.Count));
        model.Search = "weather";
        Assert.Empty(model.Shown);
        model.Search = "天气";
        Assert.Equal("误伤过天气图标", Assert.Single(model.Shown).Beside);
        model.Close();
    }

    [Fact]
    public async Task MovedTheOtherLinesStayTheSame()
    {
        var (sample, model) = await Open("notes");
        string before = File(sample);
        string[] keys = [.. model.Shown.Select(r => r.Key)];
        ulong?[] hits = [.. model.Rules.Select(r => model.About(r).Hit?.Hits)];
        // The first under 广告 becomes the last of the block above it.
        var moved = model.Move(2, new(2, true));
        Assert.Equal((2, new RuleLayout.Seam(3, Spaced: true, Above: "广告")), (model.Layout.Lines[3].Rule, model.Layout.Lines[4].Seam));
        var shown = model.Layout.Lines;
        await moved;
        Assert.Equal(shown, model.Layout.Lines);
        Assert.Equal(keys.Order(), model.Shown.Select(r => r.Key).Order());
        Assert.Equal(hits, model.Rules.Select(r => model.About(r).Hit?.Hits));
        Assert.Equal("已移到第 3 条", model.Last!.Text);
        Assert.NotEqual(before, File(sample));
        await model.Undo();
        Assert.Equal(before, File(sample));
        Assert.Equal(keys, model.Shown.Select(r => r.Key));
        Assert.Null(model.Last);
        model.Close();
    }

    [Fact]
    public async Task ATitleStaysOverBothWhenTheyChangePlaces()
    {
        var (sample, model) = await Open("notes");
        int Steps() => sample.Asked.OfType<WritePatch>().Last().Patch!.Split("\"op\"").Length - 1;
        string before = File(sample);
        // Down to two under a title.
        int first = model.Layout.Lines.First(l => l.Seam?.Above == "广告").Seam!.At;
        while (model.Layout.Around(first) is var (a, b) && b > a + 1) await model.Delete(model.Rules[b], true);
        string two = File(sample);
        string upper = model.Rules[first].Rule.GetRawText(), lower = model.Rules[first + 1].Rule.GetRawText();
        await model.Move(first + 1, new(first, false));
        // The kernel keeps the title over a pair by itself.
        Assert.Equal(2, Steps());
        Assert.Equal((lower, upper, "广告", (first, first + 1)), (model.Rules[first].Rule.GetRawText(), model.Rules[first + 1].Rule.GetRawText(), model.Layout.Over(first)?.Above, model.Layout.Around(first)!.Value));
        await model.Undo();
        Assert.Equal(two, File(sample));
        // From elsewhere in front of the only one under it, and a new one there.
        await model.Delete(model.Rules[first + 1], true);
        string one = File(sample);
        await model.Move(0, new(first - 1, false));
        Assert.Equal(4, Steps());
        Assert.Equal(("广告", (first - 1, first)), (model.Layout.Over(first - 1)?.Above, model.Layout.Around(first)!.Value));
        await model.Undo();
        Assert.Equal(one, File(sample));
        model.Add(first);
        model.Type("shop.example");
        Assert.True(await model.Save(Life.Always));
        Assert.Equal((first, "广告", (first, first + 1)), (model.Editing!.Of!.Index, model.Layout.Over(first)?.Above, model.Layout.Around(first)!.Value));
        await model.Undo();
        Assert.Equal(one, File(sample));
        Assert.NotEqual(before, one);
        model.Close();
    }

    [Fact]
    public async Task WhatIsWrittenOverTheOnlyRuleGoesWithIt()
    {
        var (sample, model) = await Open("notes");
        // One is left under 广告, with a comment beside it, and one under the title of the company.
        await model.Delete(model.Rules[2], true);
        await model.Delete(model.Rules[6], true);
        string before = File(sample);
        Assert.Equal(("广告", (2, 2), "公司，要先连 VPN", (5, 5)), (model.Layout.Over(2)?.Above, model.Layout.Around(2)!.Value, model.Layout.Over(5)?.Above, model.Layout.Around(5)!.Value));
        async Task Goes(RuleLayout.Place to, bool apart)
        {
            var moved = model.Move(2, to);
            // The list shows at once what the kernel then says.
            var shown = model.Layout.Lines;
            string? beside = model.Layout.Beside(to.At);
            await moved;
            Assert.Equal(shown, model.Layout.Lines);
            Assert.Equal((beside, "广告\n误伤过天气图标"), (model.Layout.Beside(to.At), model.Layout.Comment(to.At)));
            Assert.Equal(apart ? ("误伤过天气图标", "广告", (to.At, to.At)) : ("广告\n误伤过天气图标", null, model.Layout.Around(to.At)!.Value), (beside, model.Layout.Over(to.At)?.Above is "广告" ? "广告" : null, model.Layout.Around(to.At)!.Value));
            await model.Undo();
            Assert.Equal(before, File(sample));
        }
        await Goes(new(1, true), false);
        await Goes(new(0, false), false);
        await Goes(new(2, true), true);
        await Goes(new(4, true), true);
        await Goes(new(5, false), false);
        model.Close();
    }

    [Fact]
    public async Task ARuleThatCouldNotMoveGoesBack()
    {
        var (sample, model) = await Open("notes");
        string[] keys = [.. model.Shown.Select(r => r.Key)];
        sample.Refuses = p => p is WritePatch ? "no" : null;
        await model.Move(0, new(4, true));
        Assert.Equal(keys, model.Shown.Select(r => r.Key));
        Assert.NotNull(sample.Store.ActionError);
        Assert.Null(model.Last);
        Assert.True(model.CanMove(model.Rules[0]));
        model.Close();
    }

    [Fact]
    public async Task ATitleIsChangedOnlyWhenSaved()
    {
        var (sample, model) = await Open("notes");
        string before = File(sample);
        int asked = 0;
        model.Asking += () => asked++;
        model.Note(NoteSide.Above, 2);
        Assert.Equal(("广告", false, false), (model.Noting!.Text, model.Noting.Changed, model.Unsaved));
        model.LeaveNote();
        Assert.Equal((null, 0), (model.Noting, asked));
        model.Note(NoteSide.Above, 2);
        model.Write("广告和统计");
        model.LeaveNote();
        Assert.Equal((1, "注释有改动，还没保存"), (asked, model.Question));
        model.Stay();
        Assert.Equal("广告和统计", model.Noting!.Text);
        model.DiscardNote();
        Assert.Equal(("广告", 0), (model.Layout.Over(2)!.Above, Writes(sample)));
        model.Note(NoteSide.Above, 2);
        model.Write("广告和统计");
        Assert.True(await model.SaveNote());
        Assert.Equal((null, "广告和统计"), (model.Noting, model.Layout.Over(2)!.Above));
        await model.Undo();
        Assert.Equal(("广告", before), (model.Layout.Over(2)!.Above, File(sample)));
        model.Close();
    }

    [Fact]
    public async Task EmptiedItIsGoneAndTheSpaceStays()
    {
        var (_, model) = await Open("notes");
        model.Note(NoteSide.Above, 2);
        model.Write(" \n");
        Assert.True(await model.SaveNote());
        Assert.Equal((new RuleLayout.Seam(2, Spaced: true), "已去掉注释"), (model.Layout.Over(2), model.Last!.Text));
        model.Note(NoteSide.Above, 2);
        model.Write("又有了");
        Assert.True(await model.SaveNote());
        Assert.Equal(("又有了", "已加注释"), (model.Layout.Over(2)!.Above, model.Last!.Text));
        model.Note(NoteSide.Below, 8);
        model.Write("每周看一次");
        Assert.True(await model.SaveNote());
        Assert.Equal("每周看一次", model.Layout.Over(8)!.Below);
        model.Close();
    }

    [Fact]
    public async Task RulesNextToEachOtherGetOneTogether()
    {
        var (sample, model) = await Open("bare");
        string before = File(sample);
        var bare = model.Layout.Lines;
        Assert.False(model.CanNote([model.Rules[1], model.Rules[3]]));
        RuleOrigin[] few = [.. model.Rules.Skip(2).Take(3)];
        Assert.True(model.CanNote(few));
        model.Note(few);
        Assert.Equal((true, 2, bare.Count), (model.Noting!.Parts, model.Noting.At, model.Layout.Lines.Count));
        model.Write("国内");
        Assert.True(await model.SaveNote());
        Assert.Equal([new(2, Spaced: true, Above: "国内"), new(5, Spaced: true)], model.Layout.Lines.Select(l => l.Seam).OfType<RuleLayout.Seam>());
        string patch = sample.Asked.OfType<WritePatch>().Last().Patch!;
        Assert.Contains("\"first\":2", patch);
        Assert.Contains("\"last\":4", patch);
        await model.Undo();
        Assert.Equal((before, bare.Count), (File(sample), model.Layout.Lines.Count));
        model.Close();
    }

    /// <summary>Above one that has a comment already, that one is changed; and it goes with its rules when others change.</summary>
    [Fact]
    public async Task OnceMoreItIsTheOneThatIsThere()
    {
        var (sample, model) = await Open("notes");
        model.Note([model.Rules[2]]);
        Assert.Equal(("广告", false), (model.Noting!.Text, model.Noting.Parts));
        model.Write("广告和统计");
        Assert.True(await new EditDesk(sample.Store).Run(RulesModel.Remove(model.Rules[0])));
        await Sample.Until(() => model.Rules.Count == 8 && model.Noting?.At == 1);
        Assert.Equal("广告和统计", model.Noting.Text);
        Assert.True(await model.SaveNote());
        Assert.Equal("广告和统计", model.Layout.Over(1)!.Above);
        model.Close();
    }

    [Fact]
    public async Task WhatIsNotInTheFileHasNone()
    {
        var (_, model) = await Open("temporary");
        var temporary = model.Rules.Single(r => r.Overlay is not null);
        Assert.False(model.CanNote([temporary]));
        Assert.False(model.CanMove(temporary));
        model.Close();
    }

    [Fact]
    public void TheReasonsAboutCommentsStandAlone()
    {
        var data = JsonDocument.Parse("""{"diagnostics":[{"code":"rules.commented_out","message":"m","column":1,"line":1,"path":"/0/above"}]}""").RootElement;
        Assert.StartsWith("写出来像被注释掉的规则", ReasonText.Of(new RpcException(ErrorCode.InvalidConfig, "invalid", ReasonCode.RpcInvalidConfig, data: data)), StringComparison.Ordinal);
    }
}
