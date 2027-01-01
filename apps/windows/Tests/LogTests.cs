using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

[Collection("clock")]
public sealed class LogTests
{
    private const ulong Now = 1_797_560_400_000;

    private static LogEvent? Said(string json) => LogWords.Render(JsonSerializer.Deserialize<Event>(json, Wire.Options)!);

    [Theory]
    [InlineData("managed provider", null)]
    [InlineData("Windows App", "App")]
    [InlineData("rivulet config", "命令行")]
    public void SaysWhoOnlyWhenItTellsMore(string actor, string? who) => Assert.Equal(who, LogWords.Who(actor));

    [Theory]
    [InlineData("""{"kind":"config_applied","data":{"generation":52,"actor":"macOS App","source":"write"}}""", LogKind.Config, "配置已应用 · App")]
    [InlineData("""{"kind":"mode_changed","data":{"mode":"rule","previous":"global","actor":"rivulet mode"}}""", LogKind.Config, "模式从全局换成规则 · 命令行")]
    [InlineData("""{"kind":"component_error","data":{"category":"timeout","message":"timeout","name":"us-naive"}}""", LogKind.Node, "us-naive 出错 · 出站超时")]
    [InlineData("""{"kind":"group_switched","data":{"group":"auto","member":"hk-naive","network":"udp","previous":"sg-naive","reason":"failure"}}""", LogKind.Node, "自动选择 从 sg-naive 换成 hk-naive · 连接失败 · UDP")]
    [InlineData("""{"kind":"subscription_updated","data":{"name":"airport","added":3,"removed":0,"renamed":1}}""", LogKind.Node, "订阅 airport 已更新 · 新增 3 · 改名 1")]
    [InlineData("""{"kind":"system_resumed","data":{"detected_by":"notification","slept_ms":31620000}}""", LogKind.System, "从睡眠中醒来 · 睡了 8 小时 47 分")]
    [InlineData("""{"kind":"state_problem","data":{"problem":"unsupported_version","store":"rule_set_retry","name":"ads","version":9}}""", LogKind.System, "状态文件出问题 · 规则集 ads 的重试时间是第 9 版格式，已忽略")]
    [InlineData("""{"kind":"state_problem","data":{"problem":"unsupported_version","store":"rule_set_retry","name":"广告","version":9}}""", LogKind.System, "状态文件出问题 · 规则集 广告的重试时间是第 9 版格式，已忽略")]
    [InlineData("""{"kind":"state_problem","data":{"problem":"save_failed","store":"insight"}}""", LogKind.System, "状态文件出问题 · 网络洞察没能保存")]
    [InlineData("""{"kind":"resource_problem","data":{"kind":"nodes_skipped","cause":"unsupported_type","count":2,"example":"x","name":"airport"}}""", LogKind.Node, null)]
    [InlineData("""{"kind":"lifecycle","data":{"kind":"reload_failed","cause":"invalid","keeping":7}}""", LogKind.Config, "运行阶段 · 重新读取配置失败：配置有错，沿用原配置")]
    [InlineData("""{"kind":"routes_changed","data":{"change":"interface","previous":{"name":"en0"},"current":{"name":"en7"}}}""", LogKind.System, "路由有变化 · 默认网卡从 en0 换成 en7")]
    [InlineData("""{"kind":"routes_changed","data":{"change":"interface","previous":{"name":"en0"},"current":{"name":"en0"}}}""", LogKind.System, "路由有变化 · en0 的网关变了")]
    [InlineData("""{"kind":"observation_added","data":{"id":1,"evidence":2,"started_ms":1,"fact":{"kind":"mtu_blackhole"},"path":{"kind":"node","instance":1,"tag":"hk"}}}""", LogKind.Node, null)]
    [InlineData("""{"kind":"network_changed","data":{"change":"offline"}}""", LogKind.System, "网络断开")]
    [InlineData("""{"kind":"system_problem","data":{"kind":"block_when_down_failed","error":"denied"}}""", LogKind.System, "系统设置出问题 · 没能设置崩溃时断网")]
    [InlineData("""{"kind":"system_problem","data":{"kind":"a_later_one"}}""", LogKind.System, "系统设置出问题 · a_later_one")]
    [InlineData("""{"kind":"insight_finding_ended","data":{"network":"n1","states":["slower","lossy"],"cause":{"kind":"outbound","outbound":"hk"},"since_ms":1,"window_start_ms":1,"window_end_ms":2,"ended":"superseded","evidence":[]}}""", LogKind.Node, "hk 被别的问题取代")]
    public void SaysEvents(string json, LogKind kind, string? text)
    {
        var said = Said(json)!;
        Assert.Equal(kind, said.Kind);
        if (text is not null) Assert.Equal(text, said.Text);
        Assert.DoesNotContain("{", said.Text);
        Assert.DoesNotContain(said.Fields, f => f.Value.Length == 0);
    }

    private sealed record Sentences(List<Sentence> events);
    private sealed record Sentence(Event @event, string zh);

    /// <summary>The log and the notifications say what the kernel names, in the sample every client reads.</summary>
    [Fact]
    public void SaysTheSharedSentences()
    {
        string file = Path.Combine(AppContext.BaseDirectory, "sentences", "sentences.json");
        foreach (var row in JsonSerializer.Deserialize<Sentences>(File.ReadAllText(file), Wire.Options)!.events)
        {
            Assert.Contains(row.zh, LogWords.Render(row.@event)!.Text, StringComparison.Ordinal);
            var item = row.@event switch
            {
                Event.AttentionRaised { Data: var d } => d,
                Event.AttentionUpdated { Data: var d } => d,
                _ => null,
            };
            if (item is not null) Assert.Equal(row.zh, Notifier.Say(item, _ => null).Title);
        }
    }

    [Fact]
    public void KeepsWhatItCannotSay()
    {
        Assert.Null(Said("""{"kind":"of_another_version","data":{}}"""));
        var line = LogEvent.Of(new() { Seq = 1, TimeMs = Now, Level = LogLevel.Warn, Message = "plain words" });
        Assert.True(line.Raw);
        Assert.Equal("plain words", line.Text);
    }

    [Fact]
    public void NamesNetworksAsTheyAreCalledNow()
    {
        var said = Said("""{"kind":"network_changed","data":{"change":"interface","network":{"id":"n1","kind":"wifi","name":"旧名","name_source":"user"}}}""")!;
        Assert.Equal("网络换成 旧名", said.Text);
        Assert.Equal("网络换成 新名", said.Named(id => id == "n1" ? "新名" : null).Text);
        Assert.Equal("网络换成 旧名", said.Named(_ => null).Text);
    }

    private static (LogEntry, LogEvent) Line(ulong seq, string text, LogLevel level = LogLevel.Info, ulong at = Now)
    {
        var entry = new LogEntry { Seq = seq, TimeMs = at, Level = level, Message = text };
        return (entry, LogEvent.Of(entry));
    }

    [Fact]
    public void FoldsRunsAndHeadsDays()
    {
        ulong day = 86_400_000;
        (LogEntry, LogEvent)[] lines = [Line(1, "a", at: Now - 2 * day), Line(2, "a", at: Now - day), Line(3, "a"), Line(4, "a"), Line(5, "a", LogLevel.Error), Line(6, "a")];
        var rows = LogLines.Rows(lines, Now, false);
        Assert.Equal(3, rows.Count(r => r.Day is not null));
        Assert.Equal("今天", rows[4].Day);
        Assert.Equal([1, 1, 2, 1, 1], rows.Where(r => r.Day is null).Select(r => r.Entries.Count));
        Assert.Equal("3", rows[5].Key);
        // The text as written is not folded.
        Assert.Equal(6, LogLines.Rows(lines, Now, true).Count(r => r.Day is null));
    }

    [Fact]
    public void MarksKeepTheWorst()
    {
        var index = new LogIndex(LogLines.Rows(Enumerable.Range(1, 1000).Select(i => Line((ulong)i, $"{i}", i == 503 ? LogLevel.Error : i == 505 ? LogLevel.Warn : LogLevel.Info)), Now, false));
        Assert.Equal((1, 1, 1000), (index.Count(LogLevel.Error), index.Count(LogLevel.Warn), index.Total));
        var marks = index.Marks(50, null);
        Assert.Equal(50, marks.Count);
        Assert.Equal("503", marks.Single(m => m.Level == LogLevel.Error).Key);
        Assert.Contains(index.Marks(50, "7"), m => m.Key == "7");
        Assert.Equal("503", index.Previous(LogLevel.Error, null)!.Key);
        Assert.Equal("503", index.Previous(LogLevel.Error, "503")!.Key);
        Assert.Equal("503", index.Previous(LogLevel.Error, "900")!.Key);
    }

    [Fact]
    public async Task ReadsFiltersAndHoldsStill()
    {
        var sample = await Sample.Open();
        var model = new LogsModel(sample.Store);
        await Sample.Next(done => model.Changed += done, model.Open);
        int all = model.Rows.Sum(r => r.Entries.Count);
        Assert.Equal(26, all);
        Assert.All(model.Rows, r => Assert.DoesNotContain("{", r.Event?.Text ?? ""));
        model.Least = LogLevel.Error;
        Assert.Equal(4, model.Rows.Sum(r => r.Entries.Count));
        Assert.Equal("只看错误", model.Filter);
        model.Least = LogLevel.Trace;
        model.Search = "IPHONE";
        Assert.Single(model.Rows, r => r.Day is null);
        model.Search = "";
        model.Paused = true;
        var entry = new LogEntry { Seq = 9_000_000, TimeMs = Clock.Now, Level = LogLevel.Info, Message = "new" };
        await Sample.Next(done => model.Changed += done, () => sample.Tell(new Notice.Log { Generation = 1, Data = entry }));
        Assert.Equal((1, all), (model.Arrived, model.Rows.Sum(r => r.Entries.Count)));
        model.Paused = false;
        Assert.Equal(all + 1, model.Rows.Sum(r => r.Entries.Count));
        await model.Keep(LogLevel.Debug);
        Assert.Equal(LogLevel.Debug, model.Kept);
    }

    /// <summary>What is read further back does not go while it is read, unless as much again came.</summary>
    [Fact]
    public async Task KeepsTheLinesThatAreRead()
    {
        var sample = await Sample.Open();
        var model = new LogsModel(sample.Store);
        await Sample.Next(done => model.Changed += done, model.Open);
        ulong seq = 9_000_000;
        int Lines() => model.Rows.Sum(r => r.Entries.Count);
        void Say(int lines)
        {
            for (int i = 0; i < lines; i++) sample.Tell(new Notice.Log { Generation = 1, Data = new() { Seq = ++seq, TimeMs = Clock.Now, Level = LogLevel.Info, Message = "new" } });
        }
        Say(LogsModel.Most);
        Assert.Equal(LogsModel.Most, Lines());
        model.Reading = true;
        Say(100);
        Assert.Equal(LogsModel.Most + 100, Lines());
        Say(LogsModel.Most);
        Assert.Equal(2 * LogsModel.Most, Lines());
        model.Reading = false;
        Assert.Equal(LogsModel.Most, Lines());
    }

    /// <summary>A list goes along with what is new only while it stands there, and never against the user.</summary>
    [Fact]
    public void AListFollowsUntilItIsScrolledAway()
    {
        var follow = new ListFollow(end: true);
        // The program put it at its end; hearing of that changes nothing, nor does a list that fits.
        follow.Placed(500);
        Assert.False(follow.Moved(500, 500, true));
        Assert.False(follow.Moved(0, 0, true));
        // The first notch already, before it got anywhere.
        Assert.True(follow.Moved(480, 500, false));
        Assert.False(follow.On);
        // What comes below meanwhile, or passing by the end, does not take it along; standing there does.
        Assert.False(follow.Moved(500, 600, true));
        Assert.False(follow.Moved(600, 600, false));
        Assert.True(follow.Moved(600, 600, true));
        Assert.True(follow.On);
        // A list whose new rows come first holds the row that is read by moving down: it still goes along afterwards.
        var first = new ListFollow(end: false);
        first.Placed(60);
        Assert.False(first.Moved(60, 900, true));
        Assert.True(first.On);
        Assert.True(first.Moved(90, 900, true));
        Assert.False(first.Moved(0, 900, false));
        Assert.True(first.Moved(0, 900, true));
    }

    /// <summary>A kernel that started again counts its lines from 1: those before it do not stand behind the new ones, nor hide what comes.</summary>
    [Fact]
    public async Task FollowsAKernelThatStartedAgain()
    {
        var sample = await Sample.Open();
        var model = new LogsModel(sample.Store);
        await Sample.Next(done => model.Changed += done, model.Open);
        // As the lines of a kernel that ran a short while are numbered.
        LogEntry Said(ulong seq, string message) => new() { Seq = seq, TimeMs = Clock.Now, Level = LogLevel.Info, Message = message };
        sample.Kernel.Restart(3);
        await sample.Store.Refresh();
        await Sample.Until(() => model.Rows.Sum(r => r.Entries.Count) == 3);
        for (ulong seq = 4; seq < 40; seq++) sample.Tell(new Notice.Log { Generation = 1, Data = Said(seq, $"before {seq}") });
        await Sample.Until(() => model.Rows.Sum(r => r.Entries.Count) == 39);
        sample.Kernel.Restart(2);
        await sample.Store.Refresh();
        await Sample.Until(() => model.Rows.Sum(r => r.Entries.Count) == 2);
        await Sample.Next(done => model.Changed += done, () => sample.Tell(new Notice.Log { Generation = 1, Data = Said(3, "after") }));
        Assert.Equal("after", model.Rows[^1].Last!.Message);
        Assert.Equal(3, model.Rows.Sum(r => r.Entries.Count));
    }

    [Fact]
    public async Task SaysWhatWaitsAndWhatHappened()
    {
        var sample = await Sample.Open();
        var model = new ActivityModel(sample.Store);
        await Sample.Next(done => model.Changed += done, model.Load);
        var now = model.Now;
        Assert.True(model.Loaded);
        Assert.Equal(["us-naive", "ads", "airport"], now.Pending.Select(p => p.About?.Name is "proxy" ? "us-naive" : p.About?.Name));
        Assert.All(now.Pending, p => Assert.NotEmpty(p.Buttons));
        Assert.Equal(["tokyo-naive", "youtube.com"], now.Current.Select(item => item.About!.Name));
        // What still holds stands above and is not said again among what happened.
        Assert.DoesNotContain(now.Recent, r => r.Text == now.Current[0].Text);
        Assert.Contains(now.Recent, r => r.Text.StartsWith("自动选择 从 sg-naive 换成 hk-naive", StringComparison.Ordinal));
        Assert.DoesNotContain(now.Recent, r => r.Undoable);
    }

    /// <summary>What was just changed can be taken back where it is listed.</summary>
    [Fact]
    public async Task TakesTheLastChangeBack()
    {
        var sample = await Sample.Open();
        var model = new ActivityModel(sample.Store);
        string file = sample.Store.Config!.File.Text!;
        Assert.True(await new EditDesk(sample.Store).Run(RulesModel.Remove(RuleOrigin.List(sample.Store.Config)[0])));
        model.Load();
        await Sample.Until(() => model.Now.Recent.Any(r => r.Undoable));
        Assert.True(model.Now.Recent[0].Undoable);
        // In the words of its version, not only that something was applied.
        Assert.Equal(("路由规则变了", "改了配置文件 · App"), (model.Now.Recent[0].Text, model.Now.Recent[0].Detail));
        Assert.Single(model.Now.Recent, r => r.Undoable);
        await model.TakeBack(model.Now.Recent[0]);
        Assert.Equal(file, sample.Store.Config.File.Text);
        await Sample.Until(() => model.Now.Recent.All(r => !r.Undoable));
    }

    /// <summary>A site sent another way for an hour is said by its name, once, and can be taken back while it holds.</summary>
    [Fact]
    public async Task SaysWhichSiteATemporaryChangeIsFor()
    {
        var sample = await Sample.Open();
        var model = new ActivityModel(sample.Store);
        var made = await new Rerouting(sample.Store).Send("ycombinator.com", [], "direct");
        Assert.NotNull(made);
        model.Load();
        await Sample.Until(() => model.Now.Recent.Any(r => r.Overlay == made.Id));
        var said = Assert.Single(model.Now.Recent, r => r.Text.Contains("ycombinator.com", StringComparison.Ordinal));
        Assert.Equal(("ycombinator.com → direct，1 小时后换回 · App", true), (said.Text, said.Undoable));
        await model.TakeBack(said);
        Assert.DoesNotContain(sample.Store.Config!.Overlays, o => o.Id == made.Id);
        await Sample.Until(() => model.Now.Recent.All(r => !r.Undoable));
    }
}
