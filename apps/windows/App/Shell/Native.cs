using System.Runtime.InteropServices;
using Microsoft.UI;
using Microsoft.UI.Windowing;

namespace Rivulet.App;

/// <summary>The few Win32 calls the Windows App SDK has no counterpart for.</summary>
public static partial class Native
{
    private const int WmClose = 0x0010, WmMouseMoveOutside = 0x00A0, OnCaption = 2;

    [LibraryImport("user32.dll")]
    private static partial uint GetDpiForWindow(nint window);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool SetForegroundWindow(nint window);

    [LibraryImport("user32.dll")]
    private static partial nint GetForegroundWindow();

    [LibraryImport("user32.dll", EntryPoint = "PostMessageW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool PostMessage(nint window, uint message, nint w, nint l);

    [LibraryImport("user32.dll", EntryPoint = "SendMessageW")]
    private static partial nint SendMessage(nint window, uint message, nint w, nint l);

    [LibraryImport("shell32.dll", EntryPoint = "CommandLineToArgvW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial nint CommandLineToArgv(string line, out int count);

    /// <summary>The words of a command line, as a program that starts gets them.</summary>
    public static string[] Arguments(string line)
    {
        nint words = line.Trim().Length > 0 ? CommandLineToArgv(line, out int count) : count = 0;
        if (words == 0) return [];
        try
        {
            return [.. Enumerable.Range(0, count).Select(i => Marshal.PtrToStringUni(Marshal.ReadIntPtr(words, i * nint.Size))!)];
        }
        finally
        {
            Marshal.FreeHGlobal(words);
        }
    }

    /// <summary>Opens a web page in the browser; an address that is something else is not opened.</summary>
    public static void OpenLink(string? address)
    {
        if (Uri.TryCreate(address, UriKind.Absolute, out var url) && url.Scheme is "https" or "http") _ = Windows.System.Launcher.LaunchUriAsync(url);
    }

    /// <summary>Starts a program as the user would, whom Windows may ask first.</summary>
    public static void Run(string program) => System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(program) { UseShellExecute = true })?.Dispose();

    public static nint Handle(this AppWindow window) => Win32Interop.GetWindowFromWindowId(window.Id);
    public static double Scale(AppWindow window) => GetDpiForWindow(window.Handle()) / 96.0;
    public static void Raise(AppWindow window) => SetForegroundWindow(window.Handle());
    public static bool IsInFront(AppWindow window) => GetForegroundWindow() == window.Handle();
    /// <summary>
    /// The close button stays lit up from the click that hid the window: out of sight nothing says that the pointer left it.
    /// Seen over the rest of the title bar, the pointer is off the button.
    /// </summary>
    public static void Darken(AppWindow window) => SendMessage(window.Handle(), WmMouseMoveOutside, OnCaption, 0);
    public static void PostClose(AppWindow window) => PostMessage(window.Handle(), WmClose, 0, 0);
}
