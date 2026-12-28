using System.Text;
using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

public class FirstRunTests
{
    private sealed class Host(SampleKernel kernel) : IServiceHost
    {
        public ServicePhase Phase { get; set; }
        public bool Serves => true;
        public bool HasLeftover { get; set; }
        public string? OwnConfig => null;
        public ServiceResult? Answer = ServiceResult.Done;
        public List<ServiceVerb> Asked { get; } = [];

        public Task<string?> Bundled() => Task.FromResult<string?>("0.0.0");
        public Task<ServiceResult?> Do(ServiceTask task)
        {
            Asked.Add(task.Verb);
            if (Answer is { Error: null })
            {
                Phase = ServicePhase.Running;
                kernel.IsThere = true;
            }
            return Task.FromResult(Answer);
        }
    }

    /// <summary>Reads as the sample does, or fails as told.</summary>
    private sealed class Reader : IFirstReader
    {
        public FirstFailure? Trouble { get; set; }
        public List<ConfigImportInput> Asked { get; } = [];
        public Task<FirstProfile> Read(ConfigImportInput input)
        {
            Asked.Add(input);
            return Trouble is { } e ? throw e : new SampleFirstReader().Read(input);
        }
    }

    private sealed record Setting(SampleKernel Kernel, KernelStore Store, Host Host, Reader Reader, FirstRun First)
    {
        public int Over { get; set; }
        public Task<ConfigView> View => Store.Connection.Call(Methods.ConfigGet);
        public async Task<string> Profiles() => string.Join(",", (await Store.Connection.Call(Methods.ProfileList)).Select(p => p.Name + (p.Current ? "*" : "")));
    }

    private static Setting Begin(string scene, bool done = false, bool leftover = false, Action<Setting>? watch = null)
    {
        var kernel = new SampleKernel(scene, live: false);
        var store = new KernelStore(kernel);
        var host = new Host(kernel) { Phase = SampleKernel.Installed(scene) ? ServicePhase.Running : ServicePhase.Missing, HasLeftover = leftover };
        var reader = new Reader();
        Setting? setting = null;
        var first = new FirstRun(store, new(store, host), reader, done, () => setting!.Over++);
        setting = new(kernel, store, host, reader, first);
        watch?.Invoke(setting);
        store.Start();
        return setting;
    }

    private const string Missing = SampleKernel.First + "-absent", Url = "https://sub.example.com/x?token=1";

    private static async Task<Setting> Shown(string scene)
    {
        var s = Begin(scene);
        await Sample.Until(() => s.First.Shown);
        return s;
    }

    [Theory]
    [InlineData(SampleKernel.First)]
    [InlineData(Missing)]
    public async Task ConnectsFromNothing(string scene)
    {
        var s = await Shown(scene);
        await s.First.Read(new FirstSource.Typed(Url));
        Assert.Equal((FirstStep.Connect, "示例机场", "Clash · 7 个节点 · 7 条规则", 1), (s.First.Step, s.First.Name, s.First.Holds, s.First.Left.Count));
        Assert.Equal(scene == Missing ? ServiceVerb.Install : null, s.First.Asks);
        await s.First.Connect();
        Assert.Equal((null, FirstStep.Use, true), (s.First.Error, s.First.Step, s.First.Confirmed));
        Assert.Equal(scene == Missing ? [ServiceVerb.Install] : [], s.Host.Asked);
        // In place of the blank one, under the provider's name.
        Assert.Equal("示例机场*", await s.Profiles());
        Assert.Equal(Url, (await s.View).File.Config.GetProperty("managed").GetProperty("url").GetString());
        Assert.Equal((true, false), (s.Store.Capture!.Actual.SystemProxy, s.Store.Capture.Actual.Tun));
        await Sample.Until(() => !s.First.Testing && s.First.InUse.All(p => s.Store.Latency(p.Node) is not null));
        Assert.Equal(["节点选择", "自动选择", "流媒体"], s.First.InUse.Select(p => p.Group));
        Assert.False(s.First.IsDead);
        s.First.Finish();
        await Sample.Until(() => !s.First.Shown);
        Assert.Equal((1, false), (s.Over, s.First.Fresh));
    }

    /// <summary>The first download of a subscription becomes the configuration right after it was placed, between a read and the write that builds on it.</summary>
    [Fact]
    public async Task ConnectsWhileTheSubscriptionArrives()
    {
        var s = await Shown(SampleKernel.First);
        await s.First.Read(new FirstSource.Typed(Url));
        s.Kernel.Overtaken = 2;
        await s.First.Connect();
        Assert.Equal((null, true, 0), (s.Store.ActionError, s.First.Confirmed, s.Kernel.Overtaken));
        Assert.True(s.Store.Capture!.Actual.SystemProxy);
    }

    [Fact]
    public async Task StaysWhereItIsWhenTheAdministratorSaysNo()
    {
        var s = await Shown(Missing);
        await s.First.Read(new FirstSource.Typed(Url));
        s.First.Choose(false, true);
        s.Host.Answer = null;
        await s.First.Connect();
        Assert.Equal((FirstStep.Connect, "尚未安装，仍可重试。", false, true), (s.First.Step, s.First.Error, s.First.Busy, s.First.Shown));
        Assert.Equal(((false, true), "示例机场"), (s.First.Ways, s.First.Name));
        s.Host.Answer = new ServiceResult("disk full");
        await s.First.Connect();
        Assert.Equal((FirstStep.Connect, "disk full"), (s.First.Step, s.First.Why));
        s.Host.Answer = ServiceResult.Done;
        await s.First.Connect();
        Assert.Equal((null, true), (s.First.Error, s.First.Confirmed));
        Assert.True(s.Store.Capture!.Actual.Tun);
    }

    [Theory]
    [InlineData("""{"error":{"code":-32602,"message":"invalid request: hunter2","reason_code":"import.download"}}""", "下载不到 · 检查网址和网络，再试一次")]
    [InlineData("""warning{"error":{"code":-32602,"message":"hunter2","reason_code":"import.syntax","params":{"line":3}}}""", "第 3 行起读不下去 · 内容不完整或有误，重新获取一次")]
    [InlineData("""{"error":{"code":-32002,"message":"hunter2","reason_code":"rpc.invalid_config","data":{"diagnostics":[{"line":4,"column":2,"path":"/nodes/0/servr","message":"unknown field","code":"config.unknown_field","params":{"line":4,"path":"/nodes/0/servr"}}]}}}""", "第 4 行 · nodes 1 · servr：不认识的设置")]
    [InlineData("""{"error":{"message":"hunter2"}}""", "认不出的格式 · 支持 Clash、sing-box、Surge 和分享链接")]
    [InlineData("hunter2", "认不出的格式 · 支持 Clash、sing-box、Surge 和分享链接")]
    public void SaysWhatIsWrongInWordsOfItsOwn(string printed, string words)
    {
        var e = Assert.Throws<FirstFailure>(() => FirstProfile.Of(printed, 1));
        Assert.Equal((words, null), (e.Words, e.Why));
    }

    [Fact]
    public async Task KeepsWhatWasTypedWhenItCannotBeRead()
    {
        var s = await Shown(SampleKernel.First);
        await s.First.Read(new FirstSource.Typed("https:///clash"));
        Assert.Equal((FirstStep.Import, "https:// 后面缺域名", 0), (s.First.Step, s.First.Error, s.Reader.Asked.Count));
        s.First.Text = Url;
        s.Reader.Trouble = new(FirstTrouble.Content, null, "下载不到 · 检查网址和网络，再试一次");
        await s.First.Read(new FirstSource.Typed(s.First.Text));
        Assert.Equal((FirstStep.Import, Url, "下载不到 · 检查网址和网络，再试一次", null), (s.First.Step, s.First.Text, s.First.Error, s.First.Why));
        s.Reader.Trouble = null;
        await s.First.Read(new FirstSource.Typed(s.First.Text));
        Assert.Equal((FirstStep.Connect, null), (s.First.Step, s.First.Error));
        // Back and forth keeps it too.
        s.First.Back();
        Assert.Equal((FirstStep.Import, Url), (s.First.Step, s.First.Text));
    }

    [Fact]
    public async Task ReadsAFileAndNamesTheConfigurationAfterIt()
    {
        var s = await Shown(SampleKernel.First);
        string file = Path.Combine(Path.GetTempPath(), Guid.NewGuid().ToString("N"), "公司.yaml");
        Directory.CreateDirectory(Path.GetDirectoryName(file)!);
        File.WriteAllBytes(file, [0xFF, 0xFE, 0x41, 0x00]);
        await s.First.Read(new FirstSource.Picked(file));
        Assert.Equal((FirstStep.Import, new FirstFailure(FirstTrouble.File).Words), (s.First.Step, s.First.Error));
        await s.First.Read(new FirstSource.Picked(file + ".gone"));
        Assert.Equal((FirstStep.Import, new FirstFailure(FirstTrouble.File).Words), (s.First.Step, s.First.Error));
        File.WriteAllText(file, "{}", new UTF8Encoding(true));
        await s.First.Read(new FirstSource.Picked(file));
        Assert.Equal("{}", s.Reader.Asked[^1].Text);
        Assert.Equal("公司.yaml", s.First.Name);
        await s.First.Connect();
        Assert.Equal("公司*", await s.Profiles());
        Directory.Delete(Path.GetDirectoryName(file)!, true);
    }

    [Fact]
    public async Task ChoosesAnotherWayAfterwardsWithoutImportingTwice()
    {
        var s = await Shown(SampleKernel.First);
        await s.First.Read(new FirstSource.Typed(Url));
        await s.First.Connect();
        s.First.Back();
        Assert.Equal((FirstStep.Connect, true), (s.First.Step, s.First.Shown));
        s.First.Choose(false, false);
        await s.First.Connect();
        Assert.True(s.First.Confirmed);
        Assert.Equal("示例机场*", await s.Profiles());
        Assert.Equal((false, false), (s.Store.Capture!.Actual.SystemProxy, s.Store.Capture.Actual.Tun));
        // Another one then takes the place of the first.
        s.First.Back();
        s.First.Back();
        await s.First.Read(new FirstSource.Typed("https://other.example.com/y"));
        Assert.True(s.First.Shown);
        await s.First.Connect();
        Assert.Equal("示例机场*", await s.Profiles());
        // None of them is the kernel's own file, which has to stay.
        Assert.All(await s.Store.Connection.Call(Methods.ProfileList), p => Assert.NotEqual(true, p.Startup));
    }

    /// <summary>The choice says the same as the toolbar's menu: one does not turn the other off.</summary>
    [Fact]
    public async Task CapturesBothWaysAtOnce()
    {
        var s = await Shown(SampleKernel.First);
        Assert.Equal((true, false), s.First.Ways);
        await s.First.Read(new FirstSource.Typed(Url));
        s.First.Choose(true, true);
        await s.First.Connect();
        Assert.True(s.First.Confirmed);
        Assert.Equal((true, true), (s.Store.Capture!.Actual.SystemProxy, s.Store.Capture.Actual.Tun));
    }

    /// <summary>What opens the app with Windows is asked for once the kernel runs, and not when it was refused.</summary>
    [Fact]
    public async Task SaysThatTheKernelRuns()
    {
        var s = await Shown(Missing);
        int runs = 0;
        s.First.Running += () => runs++;
        await s.First.Read(new FirstSource.Typed(Url));
        s.Host.Answer = null;
        await s.First.Connect();
        Assert.Equal(0, runs);
        s.Host.Answer = ServiceResult.Done;
        await s.First.Connect();
        Assert.Equal((1, true), (runs, s.First.Confirmed));
    }

    [Fact]
    public async Task FollowsAnotherComputerOnceItRuns()
    {
        var s = await Shown(Missing);
        await s.First.Read(new FirstSource.Follow());
        Assert.False(s.First.TakeFollowing());
        await s.First.Connect();
        Assert.Empty(s.Reader.Asked);
        Assert.Equal("默认*", await s.Profiles());
        Assert.Equal((true, true, false), (s.First.Confirmed, s.First.TakeFollowing(), s.First.TakeFollowing()));
    }

    [Fact]
    public async Task ComesBackAfterLater()
    {
        var s = await Shown(SampleKernel.First);
        s.First.Text = Url;
        await s.First.Read(new FirstSource.Typed(Url));
        s.First.Later();
        await Task.Delay(50);
        Assert.Equal((false, true, 1), (s.First.Shown, s.First.Fresh, s.Over));
        s.First.Resume();
        Assert.Equal((true, FirstStep.Connect, Url), (s.First.Shown, s.First.Step, s.First.Text));
        // The next start only offers it.
        var next = Begin(SampleKernel.First, done: true);
        await Sample.Until(() => next.First.Fresh);
        Assert.False(next.First.Shown);
    }

    [Theory]
    [InlineData(null)]
    [InlineData(SampleKernel.Managed)]
    [InlineData(SampleKernel.Followed)]
    [InlineData(SampleKernel.Setup)]
    public async Task NeverStandsBeforeAConfigurationThatIsThere(string? scene)
    {
        var s = Begin(scene!);
        await Sample.Until(() => s.Over == 1);
        Assert.Equal((false, false), (s.First.Shown, s.First.Fresh));
        // Not even once everything is taken out of it by hand, which a provider's lets nobody do.
        if (scene == SampleKernel.Managed) await s.Store.Connection.Call(Methods.ConfigTakeover, new Takeover { Actor = "x" });
        await s.Store.Connection.Call(Methods.ConfigWrite, new WritePatch { Actor = "x", Config = ServiceModel.EmptyConfig });
        await s.Store.LoadConfig();
        await Task.Delay(50);
        Assert.False(s.First.Shown);
    }

    /// <summary>The window has nothing else in it first: not a home page of a kernel that has not said what it carries.</summary>
    [Theory]
    [InlineData(SampleKernel.First, true)]
    [InlineData(Missing, true)]
    [InlineData(null, false)]
    public async Task TheWindowWaitsUntilItIsKnownWhetherItIsNeeded(string? scene, bool needed)
    {
        var seen = new System.Collections.Concurrent.ConcurrentQueue<(bool Covers, bool Known)>();
        var s = Begin(scene!, watch: s =>
        {
            Assert.True(s.First is { Awaited: true, Covers: true, Shown: false });
            void Look() => seen.Enqueue((s.First.Covers, s.First.Known));
            s.First.Changed += Look;
            s.Store.Changed += Look;
        });
        await Sample.Until(() => s.First.Known);
        Assert.Equal((needed, needed, false), (s.First.Shown, s.First.Covers, s.First.Awaited));
        Assert.DoesNotContain((false, false), seen);
    }

    [Fact]
    public async Task NothingWaitsForItOnceItWasLeftOrNothingComes()
    {
        Begin(SampleKernel.First, done: true, watch: s => Assert.False(s.First.Covers));
        // No kernel answers and none is about to: the other page says what can be done.
        var s = Begin(Missing, leftover: true);
        await Sample.Until(() => !s.First.Covers);
        Assert.False(s.First.Known);
    }

    [Fact]
    public async Task LeavesAnEarlierInstallationToTheOtherPage()
    {
        var s = Begin(Missing, leftover: true);
        await Task.Delay(100);
        Assert.Equal((false, false, 0), (s.First.Shown, s.First.Fresh, s.Over));
    }

    [Theory]
    [InlineData(SampleKernel.First, false)]
    [InlineData(SampleKernel.First + "-dead", true)]
    public async Task SaysWhenNoNodeAnswers(string scene, bool dead)
    {
        var s = await Shown(scene);
        await s.First.Read(new FirstSource.Typed(Url));
        await s.First.Connect();
        await Sample.Until(() => !s.First.Testing && s.First.InUse.All(p => s.Store.Latency(p.Node) is not null));
        Assert.Equal((true, dead), (s.First.Confirmed, s.First.IsDead));
    }

    [Fact]
    public void KnowsAnUntouchedConfiguration()
    {
        static bool Untouched(string file) => FirstRun.IsUntouched(new()
        {
            Config = default, Generation = 1, Overlays = [], File = new() { Config = JsonDocument.Parse(file).RootElement, FromFile = true },
        });
        Assert.True(Untouched(ServiceModel.EmptyConfig));
        Assert.True(Untouched("""{"$schema":"x","final":"direct"}"""));
        Assert.False(Untouched("""{"final":"proxy"}"""));
        Assert.False(Untouched("""{"final":"direct","endpoints":[]}"""));
        Assert.False(Untouched("""{"managed":{"url":"https://a.example"}}"""));
    }
}
