using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

public sealed class TaildropTests : IDisposable
{
    private readonly string _folder = Directory.CreateTempSubdirectory("rivulet-taildrop-").FullName;
    public void Dispose() => Directory.Delete(_folder, recursive: true);

    [Theory]
    [InlineData(@"C:\private\..\CON.txt", "_CON.txt")]
    [InlineData("../... ", "_")]
    [InlineData("LPT² .png", "_LPT² .png")]
    [InlineData("aux.", "_aux")]
    [InlineData("x.txt:secret", "x.txt_secret")]
    [InlineData("desktop.ini", "_desktop.ini")]
    [InlineData("photo\u202egpj.exe", "photo_gpj.exe")]
    [InlineData("network.LnK ", "network.LnK.download")]
    public void ANameIsNeverAPathOrADevice(string name, string expected) => Assert.Equal(expected, Taildrop.Leaf(name));

    [Fact]
    public void LongAndCompoundNamesKeepTheirExtension()
    {
        Assert.Equal("archive (10).tar.gz", Taildrop.Next("archive (9).tar.gz"));
        Assert.Equal(".profile (1)", Taildrop.Next(".profile"));
        string name = Taildrop.Next(Taildrop.Leaf(new string('a', 235) + "🌙.pdf"));
        Assert.EndsWith(" (1).pdf", name);
        Assert.True(name.Length <= 240);
        Assert.DoesNotContain('�', name);
    }

    [Fact]
    public void HandleGoesBesideTheParametersAsAnUnsignedNumber()
    {
        var take = new TaildropTake { Filename = "plan.txt", Name = "ts" };
        using var wire = JsonDocument.Parse(RpcConnection.Request(1, Methods.TailscaleFileTake.Name, take, ulong.MaxValue));
        Assert.Equal(ulong.MaxValue, wire.RootElement.GetProperty("file_handle").GetUInt64());
        Assert.Equal(["filename", "name"], wire.RootElement.GetProperty("params").EnumerateObject().Select(p => p.Name));
        using var ordinary = JsonDocument.Parse(RpcConnection.Request(2, Methods.TailscaleFileList.Name, new TaildropQuery()));
        Assert.False(ordinary.RootElement.TryGetProperty("file_handle", out _));
    }

    [Theory]
    [InlineData("reply")]
    [InlineData("stop")]
    [InlineData("timeout")]
    public async Task LocalPipeKeepsTheHandleUntilReplyOrClosure(string end)
    {
        if (!OperatingSystem.IsWindows()) return;
        string name = "rivulet-test-" + Guid.NewGuid().ToString("N");
        using var pipe = new System.IO.Pipes.NamedPipeServerStream(name, System.IO.Pipes.PipeDirection.InOut, 1,
            System.IO.Pipes.PipeTransmissionMode.Byte, System.IO.Pipes.PipeOptions.Asynchronous);
        var connected = pipe.WaitForConnectionAsync();
        var settings = RpcConnection.Settings.Default;
        if (end == "timeout") settings = settings with { TakeTimeout = TimeSpan.FromMilliseconds(500) };
        var kernel = new RpcConnection(new PipeTransport(name), settings);
        kernel.Start();
        try
        {
            await connected.WaitAsync(TimeSpan.FromSeconds(5));
            using var reader = new StreamReader(pipe, leaveOpen: true);
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(5));
            await foreach (var signal in kernel.Signals.WithCancellation(limit.Token))
            {
                if (signal is KernelSignal.Opened) break;
                if (signal is KernelSignal.Status { Value: ConnectionStatus.Retrying retry }) Assert.Fail(retry.Reason);
            }
            using var subscription = JsonDocument.Parse((await reader.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(5)))!);
            Assert.False(subscription.RootElement.TryGetProperty("file_handle", out _));
            string path = Path.Combine(_folder, "actual.tmp");
            using var dest = new FileStream(path, FileMode.CreateNew, FileAccess.ReadWrite, FileShare.None);
            var take = kernel.CallFile(Methods.TailscaleFileTake, new TaildropTake { Name = "ts", Filename = "notes.txt" }, dest);
            using var request = JsonDocument.Parse((await reader.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(5)))!);
            var frame = request.RootElement;
            Assert.DoesNotContain(_folder, frame.GetRawText());
            var raw = (nint)frame.GetProperty("file_handle").GetUInt64();
            Assert.Equal(dest.SafeFileHandle.DangerousGetHandle(), raw);
            // Even if the caller lets go while Windows is delivering the request,
            // the value on the wire still names the same file.
            dest.Dispose();
            using var borrowed = new Microsoft.Win32.SafeHandles.SafeFileHandle(raw, ownsHandle: false);
            RandomAccess.Write(borrowed, "ok"u8, 0);
            if (end == "reply")
            {
                string line = $$$"""{"jsonrpc":"2.0","id":{{{frame.GetProperty("id")}}},"result":{"size":2}}""";
                await pipe.WriteAsync(System.Text.Encoding.UTF8.GetBytes(line + "\n"));
                Assert.Equal(2UL, (await take.WaitAsync(TimeSpan.FromSeconds(5))).Size);
            }
            else
            {
                if (end == "stop") kernel.Stop();
                var error = await Assert.ThrowsAsync<RpcException>(() => take.WaitAsync(TimeSpan.FromSeconds(5)));
                Assert.Equal(end == "stop" ? ErrorCode.Disconnected : ErrorCode.Timeout, error.Code);
                Assert.Null(await reader.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(1)));
            }
            Assert.Equal("ok", File.ReadAllText(path));
        }
        finally { kernel.Stop(); }
    }

    [Fact]
    public async Task DownloadAllReservesNewNamesAndWithdrawsTheInboxNotification()
    {
        var sample = await Sample.Open(SampleKernel.Drop);
        var files = new TaildropModel(sample.Store, new(0) { TaildropSave = false }, () => _folder);
        List<PostedNotice> notices = [];
        List<string> withdrawn = [];
        _ = new Notifier(sample.Store, _ => true, notices.Add, withdrawn.Add, files);
        await files.Refresh();
        Assert.Equal(2, files.Files.Count);
        Assert.Equal([true, false], notices.Select(n => n.News));
        var aim = NoticeAim.Read(notices.Last().Aim.Write());
        Assert.True(aim.Opens);
        Assert.False(aim.Saved);
        Assert.Equal("ts", aim.About?.Name);
        Assert.Contains(files.Files, a => a.Id == aim.Taildrop);
        string existing = Path.Combine(_folder, "Notes.txt");
        File.WriteAllText(existing, "mine");
        await files.SaveAll("another");
        Assert.All(files.Files, a => Assert.True(a.Waiting));
        await files.SaveAll("ts");
        Assert.Equal("mine", File.ReadAllText(existing));
        Assert.Equal("Rivulet\n", File.ReadAllText(Path.Combine(_folder, "Notes (1).txt")));
        Assert.Equal(["taildrop-ts"], withdrawn);
        Assert.False(notices.Last().News);
        Assert.Equal(files.Files.Last().Id, notices.Last().Aim.Taildrop);
        Assert.All(files.Files, a => Assert.True(File.Exists(a.Path)));
        await files.Refresh();
        Assert.Equal(2, files.Files.Count);
        Assert.Equal(2, sample.Asked.OfType<TaildropTake>().Count());
    }

    [Fact]
    public async Task AutomaticSavingKeepsPathsOutOfNotificationsAndRetriesOnlyWhenAsked()
    {
        var sample = await Sample.Open(SampleKernel.Drop);
        var files = new TaildropModel(sample.Store, new(0), () => _folder);
        List<PostedNotice> posted = [];
        _ = new Notifier(sample.Store, _ => true, posted.Add, _ => { }, files);
        sample.Refuses = p => p is TaildropTake { Filename: "Notes.txt" } ? _folder : null;
        await files.Refresh();
        await files.Refresh();
        Assert.Equal(2, sample.Asked.OfType<TaildropTake>().Count());
        Assert.Single(Directory.GetFiles(_folder));
        var denied = Assert.Single(files.Files, a => a.Waiting);
        Assert.Equal(L.Get("TaildropDenied"), denied.Problem);
        var saved = Assert.Single(posted, n => n.Aim.Saved);
        Assert.Equal(Assert.Single(files.Files, a => !a.Waiting).Id, NoticeAim.Read(saved.Aim.Write()).Taildrop);
        Assert.All(posted, n => Assert.DoesNotContain(_folder, n.Aim.Write() + n.Body + n.Title));
        sample.Refuses = _ => null;
        await files.Save(denied);
        Assert.Equal(2, Directory.GetFiles(_folder).Length);
    }

    [Fact]
    public async Task AReplyLostAfterTakeLeavesTheOnlyCopyOnDisk()
    {
        var sample = await Sample.Open(SampleKernel.Drop);
        var files = new TaildropModel(sample.Store, new(0) { TaildropSave = false }, () => _folder);
        await files.Refresh();
        sample.AfterFile = () => throw new RpcException(ErrorCode.Disconnected, "gone");
        await files.Save(files.Files[0]);
        await files.Refresh();
        var retained = Assert.Single(files.Files, a => a.Problem is not null);
        Assert.Equal(L.Get("TaildropRetained"), retained.Problem);
        Assert.Equal("Rivulet\n", File.ReadAllText(retained.Path!));
        Assert.Single(files.Files, a => a.Waiting);
    }

    [Fact]
    public async Task AFolderIsRefusedAndTheNextFileCanBeCanceledByItsTransferId()
    {
        var sample = await Sample.Open();
        var files = new TaildropModel(sample.Store, new(0), () => _folder);
        var tailnet = (await sample.Kernel.Call(Methods.TailscaleStatus, new TailscaleQuery())).Single();
        var peer = tailnet.Peers.First(p => p.TaildropTarget == true);
        string path = Path.Combine(_folder, "notes.txt");
        File.WriteAllText(path, "notes");
        await files.Send("ts", peer, [_folder, path]);
        var call = Assert.Single(sample.Asked.OfType<TaildropSend>());
        Assert.Equal((peer.Id, "notes.txt"), (call.Target, call.Filename));
        Assert.Single(files.Transfers, t => t.State == TaildropSendState.Failed);
        var sent = Assert.Single(files.Transfers, t => t.State == TaildropSendState.Sending);
        Assert.Equal(call.Id, sent.Id);
        Assert.Equal((ulong)5, sent.Size);
        sample.Tell(new Notice.TaildropSending { Generation = 1, Data = sent with { Sent = 3 } });
        Assert.Equal(60, Taildrop.Percent(files.Transfers[0]));
        await files.Cancel(files.Transfers[0]);
        Assert.Equal(sent.Id, Assert.Single(sample.Asked.OfType<TaildropCancel>()).Id);
        sample.Tell(new Notice.TaildropSending { Generation = 1, Data = sent with { State = TaildropSendState.Canceled } });
        Assert.Equal(TaildropSendState.Canceled, files.Transfers[0].State);
    }
}
