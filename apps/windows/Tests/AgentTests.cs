using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

/// <summary>What a coding agent changed: its words, its notice, its notification and putting it back.</summary>
public sealed class AgentTests
{
    private static AgentChange Change(string rest = """ "file":true,"sections":[{"section":"rules","changed":2}] """, ulong id = 1, ulong at = SampleKernel.RecordedAtMs, bool undoable = true) =>
        JsonSerializer.Deserialize<AgentChange>($$"""{"id":{{id}},"actor":"claude-code","since_ms":{{SampleKernel.RecordedAtMs}},"at_ms":{{at}},"from_generation":3,"generation":5,"undoable":{{(undoable ? "true" : "false")}},{{rest}}}""", Wire.Options)!;

    private static Notice.AgentChanges Tells(params AgentChange[] list) => new() { Generation = 1, Data = list };

    [Theory]
    [InlineData(""" "file":true,"sections":[{"section":"rules","changed":2}] """, "Claude Code 改了 2 条规则", null)]
    [InlineData(""" "file":true,"sections":[{"section":"nodes","changed":1},{"section":"dns","changed":3}],"mode":"global" """, "Claude Code 改了 1 个节点", "改了 DNS · 切到全局模式")]
    [InlineData(""" "selections":[{"group":"proxy","member":"hk"}] """, "Claude Code 把「proxy」换到「hk」", null)]
    [InlineData(""" "temporary":[{"section":"final","changed":1}],"removed_overlays":2 """, "Claude Code 临时改了默认去向", "撤销了 2 项临时修改")]
    [InlineData(""" "capture":{"system_proxy":true,"tun":true},"device":["proxy"] """, "Claude Code 打开了系统代理和 TUN", "改了本机设置")]
    [InlineData(""" "capture":{} """, "Claude Code 关闭了接管", null)]
    // One the kernel took back says why.
    [InlineData(""" "taken_back":{"code":"link.change_unconfirmed","params":{"device":"iPhone"}},"sections":[{"section":"rules","changed":1}] """, "Claude Code 改了 1 条规则", "改完和 iPhone 连不上了，已经退回")]
    // Only comments changed.
    [InlineData(""" "file":true """, "Claude Code 改了配置文件", null)]
    [InlineData(""" "file":true,"sections":[{"section":"later","changed":1}] """, "Claude Code 改了其他设置", null)]
    public void SaysWhoChangedWhat(string change, string title, string? detail)
    {
        var c = Change(change);
        Assert.Equal((title, detail), (AgentText.Title(c), AgentText.Detail(c)));
    }

    [Fact]
    public void KnowsTheAgentsByWhatTheySignWith()
    {
        Assert.Equal(["Codex", "my-agent", "Agent"], new[] { "codex", "my-agent", null }.Select(AgentText.Name));
        // The history and the log name them the same.
        Assert.Equal("Claude Code", LogWords.Who("claude-code"));
    }

    private static JsonElement Json(string text) => JsonDocument.Parse(text).RootElement;

    [Fact]
    public void ListsTheEntriesThatDiffer()
    {
        var before = Json("""{"final":"proxy","nodes":[{"name":"hk","port":1},{"name":"jp"}],"rules":[{"domain":["a.example"],"to":"proxy"},{"domain":["b.example"],"to":"direct"}],"dns":{"final":"a"},"log":1}""");
        var after = Json("""{"final":"direct","nodes":[{"name":"hk","port":2},{"name":"us"}],"rules":[{"domain":["b.example"],"to":"direct"},{"domain":["c.example"],"action":"reject"}],"dns":{"final":"b"},"log":2}""");
        Assert.Equal(
        [
            new(LineChange.Added, "规则", "域名 c.example", "拦截"), new(LineChange.Removed, "规则", "域名 a.example", "proxy"),
            new(LineChange.Edited, "默认去向", "proxy", "直连"),
            new(LineChange.Edited, "节点", "hk"), new(LineChange.Added, "节点", "us"), new(LineChange.Removed, "节点", "jp"),
            new(LineChange.Edited, "DNS", "final"), new(LineChange.Edited, "其他设置", "log"),
        ], ConfigLine.Between(before, after));
        Assert.Empty(ConfigLine.Between(before, before));
        // The same rules in another order are neither new nor gone.
        var turned = ConfigLine.Between(Json("""{"rules":[{"domain":"a.example"},{"domain":"b.example"}]}"""), Json("""{"rules":[{"domain":"b.example"},{"domain":"a.example"}]}"""));
        Assert.Equal(LineChange.Edited, Assert.Single(turned).Change);
    }

    [Fact]
    public async Task NotifiesOnceAndAgainWhenItGoesOnAfterAMinute()
    {
        var sample = await Sample.Open();
        var (posted, withdrawn) = (new List<PostedNotice>(), new List<string>());
        _ = new Notifier(sample.Store, _ => true, posted.Add, withdrawn.Add);
        ulong now = Clock.Now;
        sample.Tell(Tells(Change(at: now)));
        sample.Tell(Tells(Change(at: now)));
        var one = Assert.Single(posted);
        Assert.Equal(("Claude Code 改了 2 条规则", 1UL, "撤销", true), (one.Title, one.Aim.Change, one.Aim.Label, one.News));
        // What follows at once only brings it up to date.
        sample.Tell(Tells(Change(at: now + 9_000, undoable: false)));
        Assert.False(one.Aim.Opens);
        Assert.Equal((2, one.Id, false, false, "查看"), (posted.Count, posted[1].Id, posted[1].News, posted[1].Sound, posted[1].Aim.Label));
        Assert.True(posted[1].Aim.Opens);
        sample.Tell(Tells(Change(at: now + 61_000)));
        Assert.Equal((3, true), (posted.Count, posted[2].News));
        // Undone, it goes; one that is old when the app comes to it says nothing.
        sample.Tell(Tells());
        Assert.Equal([one.Id], withdrawn);
        sample.Tell(Tells(Change(id: 2, at: now - 61_000)));
        Assert.Equal(3, posted.Count);
    }

    [Fact]
    public async Task IsNewsUntilTheUserLooked()
    {
        var sample = await Sample.Open();
        var model = new ActivityModel(sample.Store);
        Assert.Null(model.News);
        sample.Tell(Tells(Change()));
        Assert.Equal(1UL, model.News?.Id);
        Assert.Equal(1UL, Assert.Single(model.Now.Changes).Id);
        // It waits for nobody.
        Assert.DoesNotContain(model.Now.Pending, p => p.Text.Contains("Claude", StringComparison.Ordinal));
        model.Look();
        Assert.Null(model.News);
        sample.Tell(Tells(Change(at: SampleKernel.RecordedAtMs + 1)));
        Assert.NotNull(model.News);
    }

    [Fact]
    public async Task PutsItBackUnlessSomeoneChangedThingsSince()
    {
        var sample = await Sample.Open(SampleKernel.Agent);
        var change = Assert.Single(sample.Store.AgentChanges);
        Assert.False(await sample.Store.UndoAgent(change.Id));
        Assert.Null(sample.Store.ActionError);
        await sample.Store.Refresh();
        Assert.Empty(sample.Store.AgentChanges);

        sample.Kernel.AgentChanged(refuses: true);
        await sample.Store.Refresh();
        Assert.True(await sample.Store.UndoAgent(Assert.Single(sample.Store.AgentChanges).Id));
        Assert.Equal("没有撤销：之后又有别的改动", sample.Store.ActionError);
        Assert.Null(sample.Store.Undoing);
        Assert.False(Assert.Single(sample.Store.AgentChanges).Undoable);
        // Gone meanwhile: nothing to tell.
        Assert.False(await sample.Store.UndoAgent(99));
        Assert.Null(sample.Store.ActionError);
    }
}
