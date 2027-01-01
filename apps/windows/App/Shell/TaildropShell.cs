using System.Runtime.InteropServices;
using Microsoft.UI.Xaml;
using Microsoft.Windows.Storage.Pickers;
using Rivulet.Control;
using Windows.Storage;
using Windows.System;

namespace Rivulet.App;

/// <summary>A notification goes to an inbox, even when its endpoint is already in view.</summary>
public sealed record TaildropTarget(string Endpoint, string Id);

internal static partial class TaildropShell
{
    [LibraryImport("shell32.dll")]
    private static partial int SHGetKnownFolderPath(in Guid id, uint flags, nint token, out nint path);

    public static string Downloads()
    {
        var downloads = new Guid("374DE290-123F-4565-9164-39C4925E467B");
        int hr = SHGetKnownFolderPath(downloads, 0, 0, out nint path);
        try
        {
            return hr == 0 && Marshal.PtrToStringUni(path) is { } folder ? folder
                : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "Downloads");
        }
        finally { Marshal.FreeCoTaskMem(path); }
    }

    // Never launch the received file, even when it appears harmless.
    public static async Task<bool> Reveal(string path)
    {
        try
        {
            var folder = await StorageFolder.GetFolderFromPathAsync(Path.GetDirectoryName(path)!);
            var options = new FolderLauncherOptions();
            options.ItemsToSelect.Add(await StorageFile.GetFileFromPathAsync(path));
            return await Launcher.LaunchFolderAsync(folder, options);
        }
        catch (Exception e) when (Unavailable(e)) { return false; }
    }

    public static bool Unavailable(Exception e) => e is COMException or IOException or UnauthorizedAccessException or InvalidOperationException or ArgumentException or OperationCanceledException;

    public static async void Pick(FrameworkElement from, AppContext app, string endpoint, TailscalePeer peer)
    {
        try
        {
            var picker = new FileOpenPicker(from.XamlRoot.ContentIslandEnvironment.AppWindowId) { FileTypeFilter = { "*" } };
            var picked = await picker.PickMultipleFilesAsync();
            if (picked is not null && app.Endpoints.Tailnet(endpoint)?.Peers.Any(p => p.Id == peer.Id && p.TaildropTarget == true) == true)
                await app.Files.Send(endpoint, peer, picked.Select(p => p.Path));
        }
        catch (Exception e) when (Unavailable(e)) { app.Store.SetError(L.Get("TaildropSendFailed")); }
    }
}
