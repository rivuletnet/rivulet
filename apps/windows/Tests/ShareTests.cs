using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

public class ShareTests
{
    private sealed class Host : IServiceHost
    {
        public ServicePhase Phase => ServicePhase.Running;
        public bool Serves => true;
        public bool HasLeftover => false;
        public string? OwnConfig => null;
        public Task<string?> Bundled() => Task.FromResult<string?>(null);
        public Task<ServiceResult?> Do(ServiceTask task) => Task.FromResult<ServiceResult?>(ServiceResult.Done);
    }

    private sealed record Setting(Sample Sample, SampleShare Share, FirstRun First, NearbyModel Nearby)
    {
        public List<(string Said, string? Use)> Told { get; } = [];
        public KernelStore Store => Sample.Store;
        public async Task<IReadOnlyList<ProfileInfo>> Profiles() => await Store.Connection.Call(Methods.ProfileList);
        public Task<string> Text(string name) => Store.Connection.Call(Methods.ProfileRead, new ProfileName { Name = name });
    }

    private static async Task<Setting> Begin(string? scene = null)
    {
        var sample = await Sample.Open(scene);
        var share = new SampleShare(live: false);
        var first = new FirstRun(sample.Store, new(sample.Store, new Host()), new SampleFirstReader(), false, () => { }, share);
        var nearby = new NearbyModel(sample.Store, first, share);
        var setting = new Setting(sample, share, first, nearby);
        nearby.Told += (said, use) => setting.Told.Add((said, use));
        // Whether there is anything set up is asked with the next change.
        await sample.Store.Refresh();
        return setting;
    }

    private static readonly string Show = NearbyCommand.Show(true), Hide = NearbyCommand.Show(false), Look = NearbyCommand.Look(true), Rest = NearbyCommand.Look(false);

    [Fact]
    public void SpeaksWithTheProgram()
    {
        Assert.Equal(("""{"do":"show"}""", """{"do":"hide"}""", """{"do":"look"}""", """{"do":"rest"}""", """{"do":"cancel"}"""), (Show, Hide, Look, Rest, NearbyCommand.Cancel));
        Assert.Equal("""{"do":"answer","offer":"7","accept":true}""", NearbyCommand.Answer("7", true));
        string send = NearbyCommand.Send("a", "日常", "{\n}\n");
        Assert.DoesNotContain('\n', send);
        Assert.Equal(("a", "日常", "{\n}\n"), (Said("to"), Said("name"), Said("text")));
        string? Said(string key) => DeviceShape.Text(JsonDocument.Parse(send).RootElement, key);

        var devices = Assert.IsType<NearbyEvent.Devices>(NearbyEvent.Of("""{"event":"devices","devices":[{"id":"a","name":"iPhone","platform":"ios"},{"id":"b","name":"?","platform":"other"}]}"""));
        Assert.Equal([new("a", "iPhone", LinkPlatform.Ios), new("b", "?", LinkPlatform.Unknown)], devices.All);
        Assert.Equal(new NearbyEvent.Trouble(NearbyTrouble.Denied), NearbyEvent.Of("""{"event":"trouble","trouble":"denied"}"""));
        Assert.Equal(new NearbyEvent.Trouble(null), NearbyEvent.Of("""{"event":"trouble","trouble":null}"""));
        Assert.Equal(new NearbyEvent.Offered("7", "iPhone", LinkPlatform.Ios, "日常", "4821"), NearbyEvent.Of("""{"event":"offered","offer":"7","device":"iPhone","platform":"ios","name":"日常","digits":"4821"}"""));
        Assert.Equal(new NearbyEvent.Received("7", "日常", "{}"), NearbyEvent.Of("""{"event":"received","offer":"7","name":"日常","text":"{}"}"""));
        Assert.Equal(["连不上", "对方正在看别人的分享", "对方的版本不同，更新后再试", "断开了"],
            new[] { "unreachable", "busy", "version", "lost" }.Select(w => ((NearbyEvent.Failed)NearbyEvent.Of($$"""{"event":"failed","why":"{{w}}"}""")!).Why));
        Assert.Null(NearbyEvent.Of("""{"event":"later"}"""));
        Assert.Null(NearbyEvent.Of("cannot"));
        Assert.Equal(["口令不对", "内容不完整，请对方重发", "要更新 Rivulet 才能打开", "内容不完整，请对方重发"],
            new[] { "passphrase", "incomplete", "newer", "absent" }.Select(w => ShareFailure.Unopened($$$$"""{"error":{"data":{"unopened":"{{{{w}}}}"}}}""").Message));
    }

    private const string Open = "附近的人可以分享给这台设备";

    /// <summary>The window shows, with the form that adds a configuration.</summary>
    private static async Task<Setting> Adding()
    {
        var s = await Begin();
        s.Nearby.Place(true, true);
        s.Nearby.Add(true);
        return s;
    }

    [Fact]
    public async Task IsSeenOnlyWhereAConfigurationIsAdded()
    {
        var s = await Begin();
        s.Nearby.Place(true, true);
        Assert.Equal((0, null), (s.Share.Joined, s.Nearby.Note));
        s.Nearby.Add(true);
        Assert.Equal((Show, Open), (Assert.Single(s.Share.Said!), s.Nearby.Note));
        // In the task bar nobody would see the question.
        s.Nearby.Place(true, false);
        Assert.Equal((null, null), (s.Share.Said, s.Nearby.Note));
        s.Nearby.Place(true, true);
        Assert.Equal((2, Show), (s.Share.Joined, Assert.Single(s.Share.Said!)));
        s.Nearby.Add(false);
        Assert.Equal((null, null), (s.Share.Said, s.Nearby.Note));
        s.Nearby.Add(true);
        Assert.Equal(3, s.Share.Joined);
        // Without a kernel nothing that comes could be kept.
        s.Store.Handle(new KernelSignal.Status(new ConnectionStatus.Retrying("")));
        Assert.Null(s.Share.Said);
    }

    [Fact]
    public async Task GoingAwayTakesAnUnansweredOfferBack()
    {
        var s = await Adding();
        s.Share.Tell(new NearbyEvent.Offered("7", "iPhone", LinkPlatform.Ios, "日常", "4821"));
        s.Nearby.Place(true, false);
        Assert.Equal((null, null, 0), (s.Nearby.Offer, s.Share.Said, s.Told.Count));
    }

    [Fact]
    public async Task WhatWasAcceptedComesWholeAfterTheUserWentOn()
    {
        var s = await Adding();
        int came = 0;
        s.Nearby.Came += () => came++;
        s.Share.Tell(new NearbyEvent.Offered("7", "iPhone", LinkPlatform.Ios, "手机", "4821"));
        s.Nearby.Answer(true);
        s.Nearby.Add(false);
        s.Nearby.Place(false, false);
        Assert.Equal([Show, NearbyCommand.Answer("7", true)], s.Share.Said);
        // It is not offered to anybody else as a place to give to.
        Assert.Null(s.Nearby.Note);
        s.Share.Tell(new NearbyEvent.Received("7", "手机", "{\"final\":\"direct\"}"));
        Assert.Equal((null, 1), (s.Share.Said, came));
        await Sample.Until(() => s.Told.Count > 0);
        Assert.Equal([("已存为「手机」", "手机")], s.Told);
    }

    [Fact]
    public async Task WhatStandsInTheWayIsSaidInItsPlace()
    {
        var s = await Adding();
        s.Share.Tell(new NearbyEvent.Trouble(NearbyTrouble.Denied));
        Assert.Equal("不能访问本地网络", s.Nearby.Note);
        s.Share.Tell(new NearbyEvent.Trouble(NearbyTrouble.Failed));
        Assert.Null(s.Nearby.Note);
        s.Share.Tell(new NearbyEvent.Trouble(null));
        Assert.Equal(Open, s.Nearby.Note);
    }

    [Fact]
    public async Task AProgramThatEndsIsNotStartedOverAndOver()
    {
        var s = await Adding();
        s.Share.Tell(new NearbyEvent.Ended());
        Assert.Equal((NearbyTrouble.Failed, 1, null), (s.Nearby.Trouble, s.Share.Joined, s.Nearby.Note));
        await s.Store.Refresh();
        Assert.Equal(1, s.Share.Joined);
        s.Nearby.Place(true, false);
        s.Nearby.Place(true, true);
        Assert.Equal((null, 2), (s.Nearby.Trouble, s.Share.Joined));
        s.Share.Works = false;
        s.Nearby.Place(false, false);
        s.Nearby.Place(true, true);
        Assert.Equal(NearbyTrouble.Failed, s.Nearby.Trouble);
    }

    [Fact]
    public async Task WhatIsAcceptedBecomesAnotherConfiguration()
    {
        var s = await Adding();
        string current = (await s.Profiles()).First(p => p.Current).Name;
        s.Share.Tell(new NearbyEvent.Offered("7", "iPhone", LinkPlatform.Ios, current, "4821"));
        Assert.Equal("4821", s.Nearby.Offer?.Digits);
        s.Nearby.Answer(true);
        Assert.Equal((null, NearbyCommand.Answer("7", true)), (s.Nearby.Offer, s.Share.Said![^1]));
        const string text = "{\n  // 来自别处\n  \"final\": \"direct\"\n}\n";
        // One that was not accepted is nobody's.
        s.Share.Tell(new NearbyEvent.Received("8", "别的", text));
        s.Share.Tell(new NearbyEvent.Received("7", current, text));
        await Sample.Until(() => s.Told.Count > 0);
        Assert.Equal([($"已存为「{current} 2」", $"{current} 2")], s.Told);
        var profiles = await s.Profiles();
        Assert.Equal(current, profiles.First(p => p.Current).Name);
        Assert.DoesNotContain(profiles, p => p.Name == "别的");
        Assert.Equal(text, await s.Text($"{current} 2"));
    }

    [Fact]
    public async Task WhatIsNotAConfigurationIsNotKept()
    {
        var s = await Adding();
        int before = (await s.Profiles()).Count;
        s.Share.Tell(new NearbyEvent.Offered("7", "iPhone", LinkPlatform.Ios, "", "4821"));
        s.Nearby.Answer(true);
        s.Share.Tell(new NearbyEvent.Received("7", "", "?"));
        await Sample.Until(() => s.Store.ActionError is not null);
        Assert.StartsWith("新建失败：", s.Store.ActionError);
        Assert.Equal((0, before), (s.Told.Count, (await s.Profiles()).Count));
    }

    [Fact]
    public async Task AnOfferCanGoAgain()
    {
        var s = await Adding();
        s.Share.Tell(new NearbyEvent.Offered("7", "iPhone", LinkPlatform.Ios, "日常", "4821"));
        s.Share.Tell(new NearbyEvent.Withdrawn("6"));
        Assert.NotNull(s.Nearby.Offer);
        s.Share.Tell(new NearbyEvent.Withdrawn("7"));
        Assert.Null(s.Nearby.Offer);
        Assert.Empty(s.Told);
        s.Share.Tell(new NearbyEvent.Offered("8", "iPhone", LinkPlatform.Ios, "日常", "1111"));
        s.Nearby.Answer(false);
        s.Share.Tell(new NearbyEvent.Withdrawn("8"));
        Assert.Empty(s.Told);
        s.Share.Tell(new NearbyEvent.Offered("9", "iPhone", LinkPlatform.Ios, "日常", "2222"));
        s.Nearby.Answer(true);
        s.Share.Tell(new NearbyEvent.Withdrawn("9"));
        // Still where it can come again: said there, until it does.
        Assert.Equal((0, true, "没收完，请对方再发一次"), (s.Told.Count, s.Nearby.Lost, s.Nearby.Note));
        s.Share.Tell(new NearbyEvent.Offered("10", "iPhone", LinkPlatform.Ios, "日常", "3333"));
        Assert.Equal(Open, s.Nearby.Note);
        s.Nearby.Answer(true);
        s.Nearby.Add(false);
        s.Share.Tell(new NearbyEvent.Withdrawn("10"));
        Assert.Equal([("没收完，请对方再发一次", null)], s.Told);
        Assert.Null(s.Share.Said);
    }

    [Fact]
    public async Task TheFirstConfigurationGoesThroughTheGuide()
    {
        var s = await Begin(SampleKernel.First);
        await Sample.Until(() => s.First.Shown);
        s.Nearby.Place(true, true);
        Assert.Equal([Show], s.Share.Said);
        s.Share.Tell(new NearbyEvent.Offered("7", "iPhone", LinkPlatform.Ios, "日常", "4821"));
        s.Nearby.Answer(true);
        s.Share.Tell(new NearbyEvent.Received("7", "日常", SampleConfig.Airport().ToJsonString()));
        await Sample.Until(() => s.First.Step == FirstStep.Connect);
        Assert.Equal(("日常", 0), (s.First.Name, s.Told.Count));
        // Nor is it seen in the steps after that one.
        Assert.Null(s.Share.Said);
        await s.First.Connect();
        Assert.Equal((null, "日常"), (s.First.Error, (await s.Profiles()).First(p => p.Current).Name));
    }

    [Fact]
    public async Task SharesWithADeviceNearby()
    {
        var s = await Begin();
        s.Nearby.Place(true, true);
        string name = (await s.Profiles()).First(p => p.Current).Name;
        var model = new ShareModel(s.Store, s.Nearby, s.Share, name);
        await model.Open();
        Assert.Equal((true, $"分享「{name}」"), (model.Ready, model.Title));
        // Who gives does not show itself.
        Assert.Equal([Look], s.Share.Said);
        s.Share.Tell(new NearbyEvent.Devices([SampleShare.Phone, SampleShare.Laptop]));
        Assert.Equal(2, model.Devices.Count);
        model.Press(SampleShare.Phone);
        Assert.Equal(NearbyCommand.Send("p", name, await s.Text(name)), s.Share.Said![^1]);
        s.Share.Tell(new NearbyEvent.Waiting("4821"));
        Assert.Equal(("p", "4821"), (model.Asked, model.Digits));
        // Its row stays while its user is asked.
        s.Share.Tell(new NearbyEvent.Devices([SampleShare.Laptop]));
        Assert.Equal(2, model.Devices.Count);
        model.Press(SampleShare.Phone);
        Assert.Equal((null, null, NearbyCommand.Cancel), (model.Asked, model.Digits, s.Share.Said![^1]));
        s.Share.Tell(new NearbyEvent.Declined());
        Assert.Null(model.Result("p"));
        s.Share.Tell(new NearbyEvent.Devices([SampleShare.Phone, SampleShare.Laptop]));
        foreach (var (end, said) in new (NearbyEvent, (string, bool?))[] { (new NearbyEvent.Declined(), ("对方没有接收", null)), (new NearbyEvent.Failed("连不上"), ("连不上", false)), (new NearbyEvent.Sent(), ("已发给对方", true)) })
        {
            model.Press(SampleShare.Phone);
            Assert.Null(model.Result("p"));
            s.Share.Tell(end);
            Assert.Equal((null, said), (model.Asked, model.Result("p")));
        }
        s.Share.Tell(new NearbyEvent.Trouble(NearbyTrouble.Denied));
        Assert.Equal("不能访问本地网络", model.Trouble);
        model.Press(SampleShare.Laptop);
        var line = s.Share.Said!;
        model.Close();
        Assert.Equal(NearbyCommand.Cancel, line[^1]);
        Assert.Null(s.Share.Said);
    }

    [Fact]
    public async Task SealsUnderAPassphraseForOtherApps()
    {
        var s = await Begin();
        await s.Store.Connection.Call(Methods.ProfileCreate, new NewProfile { Name = "短", Config = "{\"final\":\"direct\"}" });
        var model = new ShareModel(s.Store, s.Nearby, s.Share, "短");
        await model.Open();
        Assert.Equal(SampleShare.Passphrase, model.Sealed?.Passphrase);
        string[] lines = model.Message!.Split('\n');
        Assert.Equal(("用 Rivulet 打开：复制整段，粘贴到「导入」", model.Sealed!.Text, "短.rivulet"), (lines[0], lines[1], model.FileName));
        Assert.Null(ShareText.Message(ShareText.Mark + new string('a', 3000)));
        Assert.Equal((await s.Share.Open(model.Message, "K7QM 4XWP 9DHR")).Text, await s.Text("短"));
        s.Share.Works = false;
        s.Nearby.Place(true, true);
        var broken = new ShareModel(s.Store, s.Nearby, s.Share, "短");
        await broken.Open();
        Assert.Equal((null, "Rivulet 的文件不完整，请重新安装。", "找不了附近的设备"), (broken.Sealed, broken.Error, broken.Trouble));
    }

    [Fact]
    public async Task AFollowedConfigurationIsSharedWhole()
    {
        var s = await Begin(SampleKernel.Followed);
        var model = new ShareModel(s.Store, s.Nearby, s.Share, (await s.Profiles()).First(p => p.Current).Name);
        await model.Open();
        var given = ConfigText.Parse((await s.Share.Open(model.Sealed!.Text, SampleShare.Passphrase)).Text)!.Value;
        Assert.True(!given.TryGetProperty("follow", out _) && given.GetProperty("rules").GetArrayLength() > 0);
    }

    [Fact]
    public async Task ImportsWhatWasShared()
    {
        var s = await Begin();
        string text = SampleConfig.Text(SampleConfig.Airport());
        string sent = $"给你\n{ShareText.Message((await s.Share.Seal("同事的", text)).Text) ?? (await s.Share.Seal("同事的", text)).Text}";
        var model = new ImportModel(s.Store, null, s.Share);
        await model.Read(sent);
        Assert.Equal((sent, false, null), (model.Sealed, model.Kept, model.Error));
        await model.Unseal("falsch");
        Assert.Equal((sent, "口令不对"), (model.Sealed, model.Error));
        await model.Unseal("K7QM4XWP9DHR");
        if (!model.Kept) await model.KeepProfile();
        Assert.Equal((null, null, true, "同事的"), (model.Sealed, model.Error, model.Kept, model.Created));
        // Going back is to something else altogether.
        var other = new ImportModel(s.Store, null, s.Share);
        await other.Read(sent, "文件");
        other.Clear();
        Assert.Null(other.Sealed);
        await other.Read(sent[..^10]);
        await other.Unseal(SampleShare.Passphrase);
        Assert.Equal("内容不完整，请对方重发", other.Error);
    }

    [Fact]
    public async Task TheGuideOpensWhatWasShared()
    {
        var s = await Begin(SampleKernel.First);
        await Sample.Until(() => s.First.Shown);
        string sent = (await s.Share.Seal("同事的", SampleConfig.Airport().ToJsonString())).Text;
        await s.First.Read(new FirstSource.Typed(sent));
        Assert.Equal((sent, FirstStep.Import), (s.First.Sealed, s.First.Step));
        await s.First.Unseal("falsch");
        Assert.Equal((sent, "口令不对"), (s.First.Sealed, s.First.Error));
        s.First.Unasked();
        Assert.Equal((null, null), (s.First.Sealed, s.First.Error));
        await s.First.Read(new FirstSource.Typed(sent));
        await s.First.Unseal(SampleShare.Passphrase);
        Assert.Equal((null, FirstStep.Connect, "同事的"), (s.First.Sealed, s.First.Step, s.First.Name));
    }
}
