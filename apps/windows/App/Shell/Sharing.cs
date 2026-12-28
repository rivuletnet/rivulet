using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Threading.Channels;
using Microsoft.UI.Windowing;
using Rivulet.Control;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage;

namespace Rivulet.App;

/// <summary>Sharing by the program that came with the app; no kernel has to run for it.</summary>
/// <param name="name">What others see this computer as.</param>
public sealed class KernelShare(string name) : IShare
{
    private static string Program => KernelProgram.Bundled ?? KernelProgram.Path ?? throw ShareFailure.NoProgram;

    private static async Task<(string Output, int Exit)> Run(IReadOnlyList<string> args, string input)
    {
        try
        {
            return await KernelProgram.Run(Program, args, input);
        }
        catch (Exception e) when (e is IOException or System.ComponentModel.Win32Exception)
        {
            throw ShareFailure.NoProgram;
        }
    }

    private static T Read<T>(string output)
    {
        try
        {
            return JsonSerializer.Deserialize<T>(output, Wire.Options) ?? throw ShareFailure.NoProgram;
        }
        catch (JsonException)
        {
            throw ShareFailure.NoProgram;
        }
    }

    public async Task<SealedShare> Seal(string name, string text) => Read<SealedShare>((await Run(["share", "seal", "--json", $"--name={name}", "-"], text)).Output);

    public async Task<OpenedShare> Open(string text, string passphrase)
    {
        var (output, exit) = await Run(["share", "open", "--json", "-"], JsonSerializer.Serialize(new { text, passphrase }));
        return exit == 0 ? Read<OpenedShare>(output) : throw ShareFailure.Unopened(output);
    }

    public INearby Join(Action<NearbyEvent> hear)
    {
        try
        {
            return new Line(Process.Start(KernelProgram.Start(Program, ["share", "nearby", $"--name={name}"])) ?? throw ShareFailure.NoProgram, hear);
        }
        catch (Exception e) when (e is IOException or System.ComponentModel.Win32Exception)
        {
            throw ShareFailure.NoProgram;
        }
    }

    /// <summary>The program that is among the devices nearby. It goes when its input ends, which is so too when this app is no more.</summary>
    private sealed class Line : INearby
    {
        private static readonly TimeSpan Patience = TimeSpan.FromSeconds(3);

        private readonly Process _process;
        private readonly Action<NearbyEvent> _hear;
        private readonly SynchronizationContext _here = SynchronizationContext.Current!;
        private readonly Channel<string> _said = Channel.CreateUnbounded<string>();
        private bool _left;

        public Line(Process process, Action<NearbyEvent> hear)
        {
            (_process, _hear) = (process, hear);
            Task.Run(Listen);
            Task.Run(Speak);
            // Nobody reads what it complains about, and it would wait for that.
            process.ErrorDataReceived += (_, _) => { };
            process.BeginErrorReadLine();
        }

        private void Tell(NearbyEvent e) => _here.Post(_ =>
        {
            if (!_left) _hear(e);
        }, null);

        private async Task Listen()
        {
            try
            {
                while (await _process.StandardOutput.ReadLineAsync() is { } line)
                    if (NearbyEvent.Of(line) is { } e) Tell(e);
            }
            catch (Exception e) when (e is IOException or ObjectDisposedException)
            {
                // It ended.
            }
            Tell(new NearbyEvent.Ended());
        }

        private async Task Speak()
        {
            try
            {
                // A line for each: the program reads them so.
                _process.StandardInput.NewLine = "\n";
                await foreach (string command in _said.Reader.ReadAllAsync())
                {
                    await _process.StandardInput.WriteLineAsync(command);
                    await _process.StandardInput.FlushAsync();
                }
                _process.StandardInput.Close();
                await _process.WaitForExitAsync().WaitAsync(Patience);
            }
            catch (IOException)
            {
                // It ended.
            }
            catch (TimeoutException)
            {
                _process.Kill();
            }
            _process.Dispose();
        }

        public void Say(string command) => _said.Writer.TryWrite(command);

        public void Dispose()
        {
            _left = true;
            _said.Writer.TryComplete();
        }
    }
}

/// <summary>A sealed configuration on its way to another app: as a message, or as a file when it is too long for one.</summary>
public static partial class Outbox
{
    private static readonly string Folder = Path.Combine(Path.GetTempPath(), "Rivulet");

    /// <summary>Removes the files earlier ones left for the apps they went to.</summary>
    public static void Clear()
    {
        try
        {
            if (Directory.Exists(Folder)) Directory.Delete(Folder, recursive: true);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            // An app still reads one; the next time will do.
        }
    }

    private static async Task Fill(DataPackage data, ShareModel share)
    {
        if (share.Message is { } message)
        {
            data.SetText(message);
            return;
        }
        Directory.CreateDirectory(Folder);
        string path = Path.Combine(Folder, share.FileName);
        await File.WriteAllTextAsync(path, share.Sealed!.Text);
        data.SetStorageItems([await StorageFile.GetFileFromPathAsync(path)]);
    }

    public static async Task Copy(ShareModel share)
    {
        var data = new DataPackage { RequestedOperation = DataPackageOperation.Copy };
        await Fill(data, share);
        Clipboard.SetContent(data);
        // It stays there without the app.
        Clipboard.Flush();
    }

    // Windows' own panel

    [ComImport, Guid("3A3DCD6C-3EAB-43DC-BCDE-45671CE800C8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IDataTransferManagerInterop
    {
        nint GetForWindow(nint window, in Guid type);
        void ShowShareUIForWindow(nint window);
    }

    private static readonly Guid Manager = new("A5CAEE9B-8708-49D1-8D36-67D25A8DA00C");
    /// <summary>It belongs to a window, and there can have been another one since.</summary>
    private static (nint Window, DataTransferManager Manager)? _panel;
    private static ShareModel? _sending;

    /// <summary>Has Windows ask which app gets it.</summary>
    public static void Send(ShareModel share, AppWindow window)
    {
        var windows = DataTransferManager.As<IDataTransferManagerInterop>();
        if (_panel?.Window != window.Handle())
        {
            var manager = WinRT.MarshalInterface<DataTransferManager>.FromAbi(windows.GetForWindow(window.Handle(), Manager));
            _panel = (window.Handle(), manager);
            manager.DataRequested += async (_, e) =>
            {
                if (_sending is not { } sending) return;
                var wait = e.Request.GetDeferral();
                try
                {
                    e.Request.Data.Properties.Title = sending.FileName;
                    await Fill(e.Request.Data, sending);
                }
                catch (Exception wrong) when (wrong is IOException or UnauthorizedAccessException)
                {
                    e.Request.FailWithDisplayText(wrong.Message);
                }
                wait.Complete();
            };
        }
        _sending = share;
        windows.ShowShareUIForWindow(window.Handle());
    }
}
