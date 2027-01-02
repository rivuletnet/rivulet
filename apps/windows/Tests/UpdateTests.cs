using Rivulet.Control;

namespace Rivulet.Tests;

/// <summary>A newer version of the app: what is told of it, and putting it in place.</summary>
public sealed class UpdateTests
{
    private sealed class Memory : IUpdateMemory
    {
        public string? Told { get; set; }
        public string? Notified { get; set; }
        public string? Tried { get; set; }
    }

    private static AppRelease Release(string version = "9.1.0") =>
        new() { Filename = "Rivulet-setup.exe", MinimumOs = "Windows 10 21H2 (build 19044)", Published = 1, Sha256 = "", Size = 200, Summary = "- 一", Version = version };

    private static AppUpdate Status(UpdatePhase phase, AppRelease? release = null, ulong downloaded = 0, string? error = null, string? path = null) =>
        new() { Daily = true, Downloaded = downloaded, Phase = phase, Release = release, Error = error, Path = path };

    private static AppUpdate Ready(string version = "9.1.0") => Status(UpdatePhase.Ready, Release(version), 200, path: @"C:\updates\Rivulet-setup.exe");
    private static AppUpdate Broken(string error) => Status(UpdatePhase.Failed, Release(), 200, error);
    private static Notice.UpdateChanged Tells(AppUpdate update) => new() { Generation = 1, Data = update };

    private static SoftwareUpdate Of(Sample sample, Memory? memory = null, Action<string>? open = null) =>
        new(sample.Store, "9.0.9", memory ?? new(), open ?? (_ => { })) { Every = TimeSpan.FromMilliseconds(10), Patience = TimeSpan.FromSeconds(5) };

    [Fact]
    public void WhatIsShownFollowsTheKernel()
    {
        static UpdateLook? Look(AppUpdate? s, string app = "9.0.9") => UpdateLook.Of(s, app);
        Assert.All([null, Status(UpdatePhase.NoSource), Status(UpdatePhase.Unsupported), Status(UpdatePhase.Unknown)], s => Assert.Null(Look(s)));
        Assert.Equal((UpdateStage.Unknown, null), (Look(Status(UpdatePhase.Unchecked))!.Stage, Look(Status(UpdatePhase.Unchecked))!.Text));
        Assert.Equal((UpdateStage.Current, "已是最新版本"), (Look(Status(UpdatePhase.Unpublished))!.Stage, Look(Status(UpdatePhase.Current))!.Text));
        Assert.Equal("Rivulet 9.1.0 现已可用", Look(Status(UpdatePhase.Available, Release()))!.Text);
        Assert.Equal((42, "正在下载 42%"), (Look(Status(UpdatePhase.Downloading, Release(), 85))!.Percent, Look(Status(UpdatePhase.Downloading, Release(), 85))!.Text));
        Assert.Equal((UpdateStage.Ready, "有可用更新"), (Look(Ready())!.Stage, Look(Ready())!.Text));
        Assert.Equal("检查失败", Look(Status(UpdatePhase.Failed, error: "x"))!.Text);
        Assert.Equal("下载失败", Look(Status(UpdatePhase.Failed, Release(), 85, "x"))!.Text);
        Assert.Equal("下载失败", Look(Broken("update size or SHA-256 mismatch"))!.Text);
        Assert.Equal("更新失败", Look(Broken("Windows Setup failed (exit code: 1)"))!.Text);
        // The app is that version already; its kernel has yet to follow.
        Assert.All(["9.1.0", "9.10.0"], app => Assert.Equal(UpdateStage.Current, Look(Ready(), app)!.Stage));
    }

    [Theory]
    [InlineData("not enough space to stage the Windows update", "磁盘空间不足")]
    [InlineData("Windows Setup failed (exit code: 1)", "安装程序未完成")]
    [InlineData("update file SHA-256 mismatch", "安装包校验失败")]
    [InlineData("update failed, previous version restored: new kernel did not become ready", "新版本无法启动，已恢复原版本")]
    [InlineData("update failed, previous version restored: Access is denied. (os error 5)", "已恢复原版本")]
    [InlineData("update failed: x; rollback failed: y", "无法恢复原版本，请重新运行安装程序")]
    [InlineData("later", "更新未完成")]
    [InlineData(null, "更新未完成")]
    public void SaysWhyItDidNotTakeThePlace(string? error, string said) => Assert.Equal(said, UpdateReason.Of(error));

    [Fact]
    public void NotesArePlainLines() => Assert.Equal(
        [
            new(NoteKind.Heading, "新的"), new(NoteKind.Item, "规则可以加注释"), new(NoteKind.Item, "<b>粗</b>"), new(NoteKind.Item, "[链接](https://example.com)"),
            new(NoteKind.Text, "-没有空格"), new(NoteKind.Text, "#1 正文"),
        ], NoteLine.Of("# 新的\n\n- 规则可以加注释\r\n* <b>粗</b>\n  • [链接](https://example.com)\n-没有空格\n#1 正文"));

    [Fact]
    public async Task ABuildWithoutASourceShowsNothing()
    {
        var update = Of(await Sample.Open());
        Assert.Equal((null, null, false), (update.Look, update.Release, update.IsNews));
    }

    /// <summary>Once in the app and once by Windows, for each version.</summary>
    [Fact]
    public async Task ItIsToldOnceItIsHere()
    {
        var (sample, memory) = (await Sample.Open(), new Memory());
        var update = Of(sample, memory);
        var (posted, withdrawn, front) = (new List<PostedNotice>(), new List<string>(), true);
        new Notifier(sample.Store, t => t == NoticeTopic.Update && !front, posted.Add, withdrawn.Add).Follow(update);
        sample.Tell(Tells(Status(UpdatePhase.Downloading, Release(), 100)));
        Assert.False(update.IsNews);
        sample.Tell(Tells(Ready()));
        Assert.True(update.IsNews);
        Assert.Empty(posted);
        front = false;
        // The daily check does not take it away meanwhile.
        sample.Tell(Tells(Status(UpdatePhase.Checking, Release(), 200)));
        Assert.Equal("9.1.0", update.Release?.Version);
        sample.Tell(Tells(Ready()));
        var notice = Assert.Single(posted);
        Assert.Equal(("软件更新", "Rivulet 9.1.0 现已可用", false, true, null), (notice.Title, notice.Body, notice.Sound, NoticeAim.Read(notice.Aim.Write()).Update, notice.Aim.Label));
        Assert.True(notice.News);
        Assert.False(notice.Banner);
        Assert.Empty(withdrawn);
        update.Tell();
        Assert.False(update.IsNews);
        Assert.Equal(["update"], withdrawn);
        // The next start remembers, until there is another one.
        front = true;
        update = Of(sample, memory);
        Assert.False(update.IsNews);
        sample.Tell(Tells(Ready("9.2.0")));
        Assert.True(update is { IsNews: true, IsUnsaid: true });
        sample.Tell(Tells(Status(UpdatePhase.Current)));
        Assert.Null(update.Release);
    }

    [Fact]
    public async Task WhatTheUsersCheckFindsIsDownloaded()
    {
        var sample = await Sample.Open(SampleKernel.Newer + "-next");
        var update = Of(sample);
        Assert.Equal(UpdateStage.Current, update.Look?.Stage);
        await update.Check();
        await Sample.Until(() => update.Look?.Stage == UpdateStage.Ready);
        Assert.Contains(Methods.UpdateDownload.Name, sample.Asked);
        // What the kernel finds by itself it also downloads by itself, or leaves.
        int asked = sample.Asked.Count;
        sample.Tell(Tells(Status(UpdatePhase.Available, Release())));
        Assert.Equal((UpdateStage.Found, asked), (update.Look?.Stage, sample.Asked.Count));
        await update.SetDaily(false);
        Assert.False(update.Daily);
    }

    /// <summary>Nobody tells that it failed: the app asks, says why, and tries again once the kernel has looked at the package.</summary>
    [Fact]
    public async Task ThatItFailedIsSaidAndTriedAgain()
    {
        var (sample, memory) = (await Sample.Open(SampleKernel.Newer), new Memory());
        var update = Of(sample, memory);
        Assert.True(update is { CanInstall: true, Installs: true });
        await update.Install();
        Assert.Equal(("新版本无法启动，已恢复原版本", true, false, null), (update.Error, update.CanInstall, update.Busy, memory.Tried));
        Assert.Equal("99.1.0", update.Release?.Version);
        Assert.DoesNotContain(Methods.UpdateCheck.Name, sample.Asked);
        await update.Install();
        Assert.Contains(Methods.UpdateCheck.Name, sample.Asked);
        Assert.Equal(2, sample.Asked.Count(a => Equals(a, Methods.UpdateInstall.Name)));
    }

    /// <summary>The app that asked for it was ended; the one opened after says what became of it, once.</summary>
    [Fact]
    public async Task TheAppOpenedAgainSaysThatItFailed()
    {
        var (sample, memory) = (await Sample.Open(), new Memory { Tried = "9.1.0" });
        var update = Of(sample, memory);
        int back = 0;
        update.CameBack += () => back++;
        sample.Tell(Tells(Broken("Windows Setup failed (1)")));
        sample.Tell(Tells(Broken("Windows Setup failed (1)")));
        Assert.Equal((1, null, "安装程序未完成"), (back, memory.Tried, update.Error));
        memory.Tried = "9.1.0";
        sample.Tell(Tells(Status(UpdatePhase.Current)));
        Assert.Equal((1, null), (back, memory.Tried));
    }

    [Fact]
    public async Task WithoutAServiceTheInstallerIsOpened()
    {
        var sample = await Sample.Open(SampleKernel.Newer + "-open");
        string? opened = null;
        var update = Of(sample, open: path => opened = path);
        Assert.False(update.Installs);
        await update.Install();
        Assert.EndsWith(@"\Rivulet-setup.exe", opened);
        Assert.Equal((false, null), (update.Busy, update.Error));
        Assert.DoesNotContain(Methods.UpdateInstall.Name, sample.Asked);
        update = Of(sample, open: _ => throw new System.ComponentModel.Win32Exception(1223));
        await update.Install();
        Assert.Null(update.Error);
    }

    /// <summary>The service finds another license once it was asked to go on: the user agrees to it in the installer, and nothing failed.</summary>
    [Fact]
    public async Task AnotherLicenseIsAgreedToInTheInstaller()
    {
        var (sample, memory, opened) = (await Sample.Open(SampleKernel.Newer + "-license"), new Memory(), new List<string>());
        var update = Of(sample, memory, opened.Add);
        Assert.True(update is { Installs: true, NeedsConsent: false });
        await update.Install();
        Assert.True(update is { Installs: false, NeedsConsent: true, CanInstall: true, Busy: false, Error: null, Look.Stage: UpdateStage.Ready });
        Assert.Equal((0, null, "99.1.0"), (opened.Count, memory.Tried, update.Release?.Version));
        await update.Install();
        Assert.EndsWith(@"\Installers\Rivulet-setup.exe", Assert.Single(opened));
        Assert.Single(sample.Asked, a => Equals(a, Methods.UpdateInstall.Name));
        // The next start knows at once.
        Assert.True(Of(sample) is { Installs: false, NeedsConsent: true, CanInstall: true });
    }

    /// <summary>The kernel is gone while it is replaced: what is known of the update holds.</summary>
    [Fact]
    public async Task ItHoldsWhileTheKernelIsGone()
    {
        var sample = await Sample.Open(SampleKernel.Newer);
        var update = Of(sample);
        sample.Kernel.Stop();
        sample.Store.Handle(new KernelSignal.Status(new ConnectionStatus.Retrying("gone")));
        await sample.Store.LoadUpdate();
        Assert.Equal(("99.1.0", false), (update.Release?.Version, update.CanInstall));
    }
}
