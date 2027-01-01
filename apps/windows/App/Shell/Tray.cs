using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;
using Microsoft.Win32;

namespace Rivulet.App;

/// <summary>
/// The icon in the notification area and its menu: the rates, the groups with their nodes, the
/// mode, what is taken over, start and stop, and the way out. A click opens the window.
/// </summary>
public sealed unsafe partial class Tray : IDisposable
{
    private const uint Callback = 0x8001, WmDestroy = 0x0002, WmSettingChange = 0x001A, WmContextMenu = 0x007B, WmMouseMove = 0x0200, WmLeftUp = 0x0202;
    private const uint NinKeySelect = 0x0401;
    private const uint NimAdd = 0, NimModify = 1, NimDelete = 2, NimSetVersion = 4;
    private const uint NifMessage = 1, NifIcon = 2, NifTip = 4, NifShowTip = 0x80;
    private const uint MfGrayed = 1, MfChecked = 8, MfPopup = 0x10, MfSeparator = 0x800, MfRadio = 0x200;

    [StructLayout(LayoutKind.Sequential)]
    private struct IconData
    {
        public uint Size;
        public nint Window;
        public uint Id, Flags, Message;
        public nint Icon;
        public fixed char Tip[128];
        public uint State, StateMask;
        public fixed char Info[256];
        public uint Version;
        public fixed char Title[64];
        public uint InfoFlags;
        public Guid Guid;
        public nint BalloonIcon;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WindowClass
    {
        public uint Style;
        public delegate* unmanaged<nint, uint, nint, nint, nint> Procedure;
        public int ClassExtra, WindowExtra;
        public nint Instance, Icon, Cursor, Background;
        public char* MenuName;
        public char* ClassName;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Spot { public int X, Y; }

    [LibraryImport("shell32.dll", EntryPoint = "Shell_NotifyIconW")]
    private static partial int NotifyIcon(uint message, IconData* data);
    [LibraryImport("user32.dll", EntryPoint = "RegisterClassW")]
    private static partial ushort RegisterClass(WindowClass* c);
    [LibraryImport("user32.dll", EntryPoint = "CreateWindowExW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial nint CreateWindow(uint extended, string name, string title, uint style, int x, int y, int w, int h, nint parent, nint menu, nint instance, nint param);
    [LibraryImport("user32.dll")]
    private static partial int DestroyWindow(nint window);
    [LibraryImport("user32.dll", EntryPoint = "DefWindowProcW")]
    private static partial nint DefaultProcedure(nint window, uint message, nint w, nint l);
    [LibraryImport("user32.dll", EntryPoint = "RegisterWindowMessageW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial uint RegisterMessage(string name);
    [LibraryImport("user32.dll", EntryPoint = "LoadImageW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial nint LoadImage(nint instance, string name, uint type, int w, int h, uint load);
    [LibraryImport("user32.dll")]
    private static partial int DestroyIcon(nint icon);
    [LibraryImport("user32.dll")]
    private static partial int GetSystemMetricsForDpi(int index, uint dpi);
    [LibraryImport("user32.dll")]
    private static partial uint GetDpiForWindow(nint window);
    [LibraryImport("user32.dll")]
    private static partial nint CreatePopupMenu();
    [LibraryImport("user32.dll")]
    private static partial int DestroyMenu(nint menu);
    [LibraryImport("user32.dll", EntryPoint = "AppendMenuW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial int AppendMenu(nint menu, uint flags, nuint id, string? text);
    [LibraryImport("user32.dll")]
    private static partial int SetMenuDefaultItem(nint menu, uint item, uint byPosition);
    [LibraryImport("user32.dll")]
    private static partial int TrackPopupMenuEx(nint menu, uint flags, int x, int y, nint window, nint param);
    [LibraryImport("user32.dll")]
    private static partial int SetForegroundWindow(nint window);
    [LibraryImport("user32.dll")]
    private static partial int GetCursorPos(Spot* spot);
    [LibraryImport("kernel32.dll", EntryPoint = "GetModuleHandleW")]
    private static partial nint GetModuleHandle(nint name);
    // Without a public name: lets menus follow the dark theme, as Explorer's own do.
    [LibraryImport("uxtheme.dll", EntryPoint = "#135")]
    private static partial int SetPreferredAppMode(int mode);
    [LibraryImport("uxtheme.dll", EntryPoint = "#136")]
    private static partial void FlushMenuThemes();

    private static Tray? s_tray;

    private readonly KernelStore _store;
    private readonly Action _open, _quit, _stopAndQuit;
    private readonly uint _taskbarCreated;
    private readonly Ticker _hovered;
    private readonly List<Action> _choices = [];
    private readonly nint _window;
    private nint _icon;
    private string _tip = "";

    public Tray(KernelStore store, Action open, Action quit, Action stopAndQuit)
    {
        (_store, _open, _quit, _stopAndQuit) = (store, open, quit, stopAndQuit);
        s_tray = this;
        SetPreferredAppMode(1);
        nint instance = GetModuleHandle(0);
        fixed (char* name = "RivuletTray")
        {
            var c = new WindowClass { Procedure = &Procedure, Instance = instance, ClassName = name };
            RegisterClass(&c);
        }
        // A real window, never shown: message-only ones miss the taskbar's restarts.
        _window = CreateWindow(0, "RivuletTray", "Rivulet", 0, 0, 0, 0, 0, 0, 0, instance, 0);
        _taskbarCreated = RegisterMessage("TaskbarCreated");
        _hovered = new(TimeSpan.FromSeconds(8), () => Watch(false), once: true);
        LoadIcon();
        Notify(NimAdd);
        store.Changed += Refresh;
        store.Ticked += _ => Refresh();
        Refresh();
    }

    public void Dispose()
    {
        Notify(NimDelete);
        DestroyWindow(_window);
        DestroyIcon(_icon);
        s_tray = null;
    }

    [UnmanagedCallersOnly]
    private static nint Procedure(nint window, uint message, nint w, nint l) =>
        s_tray is { } tray && tray.Handle(message, w, l) ? 0 : DefaultProcedure(window, message, w, l);

    private bool Handle(uint message, nint w, nint l)
    {
        if (message == _taskbarCreated)
        {
            Notify(NimAdd);
            return true;
        }
        switch (message)
        {
            case WmSettingChange:
                LoadIcon();
                Notify(NimModify);
                return false;
            case Callback:
                switch ((uint)(l & 0xffff))
                {
                    case WmLeftUp or NinKeySelect:
                        _open();
                        break;
                    case WmContextMenu:
                        Menu((short)(w & 0xffff), (short)((w >> 16) & 0xffff));
                        break;
                    case WmMouseMove:
                        Watch(true);
                        break;
                }
                return true;
        }
        return false;
    }

    /// <summary>Rates are followed only while the pointer is about to read them.</summary>
    private void Watch(bool on)
    {
        _ = _store.ShowTraffic("tray", on);
        _hovered.Stop();
        if (on) _hovered.Start();
    }

    private string Rates => $"↓ {Format.Rate(_store.Current.Down)}   ↑ {Format.Rate(_store.Current.Up)}";

    private string Status => _store.State switch
    {
        RunState.Running => _store.CaptureLook?.Status(_store.CaptureBusy) ?? "",
        RunState.Starting => L.Get("ConnectingToCore"),
        _ => _store.Status.IsOpen ? L.Get("Stopped") : L.Get("CoreIsNotRunning"),
    };

    private void Refresh()
    {
        string tip = "Rivulet\n" + (_store.State == RunState.Running && _store.Seconds.Count > 0 ? Rates + "\n" : "") + Status;
        if (tip == _tip) return;
        _tip = tip;
        Notify(NimModify);
    }

    private void LoadIcon()
    {
        using var key = Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        bool light = key?.GetValue("SystemUsesLightTheme") is 1;
        int side = GetSystemMetricsForDpi(49, GetDpiForWindow(_window));
        string file = Path.Combine(System.AppContext.BaseDirectory, "Assets", light ? "TrayLight.ico" : "TrayDark.ico");
        nint old = _icon;
        _icon = LoadImage(0, file, 1, side, side, 0x10);
        if (old != 0) DestroyIcon(old);
        FlushMenuThemes();
    }

    private void Notify(uint message)
    {
        var data = new IconData
        {
            Size = (uint)sizeof(IconData), Window = _window, Id = 1, Flags = NifMessage | NifIcon | NifTip | NifShowTip, Message = Callback, Icon = _icon, Version = 4,
        };
        var tip = _tip.AsSpan(0, Math.Min(_tip.Length, 127));
        tip.CopyTo(MemoryMarshal.CreateSpan(ref data.Tip[0], 127));
        NotifyIcon(message, &data);
        if (message == NimAdd) NotifyIcon(NimSetVersion, &data);
    }

    private void Menu(int x, int y)
    {
        _choices.Clear();
        nint menu = CreatePopupMenu();
        void Item(string text, Action? run, bool on = false, bool radio = false, nint into = 0)
        {
            if (run is not null) _choices.Add(run);
            AppendMenu(into != 0 ? into : menu, (run is null ? MfGrayed : 0) | (on ? MfChecked : 0) | (radio ? MfRadio : 0), run is null ? 0 : (nuint)_choices.Count, text.Replace("&", "&&"));
        }
        void Line() => AppendMenu(menu, MfSeparator, 0, null);

        Item(L.Get("OpenRivulet"), _open);
        SetMenuDefaultItem(menu, 0, 1);
        Line();
        if (_store.State == RunState.Running)
        {
            Item(Rates, null);
            Line();
            // A tab puts what follows at the menu's right edge.
            foreach (string group in _store.Choices.Take(12))
            {
                nint members = CreatePopupMenu();
                string? now = _store.Selected(group);
                foreach (string member in _store.Members(group))
                    Item(_store.Summary.Label(member) + (_store.Latency(member) is { Error: null } r ? "\t" + Format.Ms(r.UnifiedMs ?? r.ColdMs ?? 0) : ""), () => _ = _store.Select(group, member), member == now, radio: true, members);
                AppendMenu(menu, MfPopup, (nuint)members, (Nodes.GroupLabel(group) + (now is null ? "" : "\t" + _store.Summary.Label(now))).Replace("&", "&&"));
            }
            if (_store.Choices.Count > 0) Line();
            // Of one there is nothing to choose.
            if (_store.Modes.Count > 1)
            {
                foreach (string mode in _store.Modes.Take(12)) Item(Words.Mode(mode), () => _ = _store.SetMode(mode), mode == _store.Mode, radio: true);
                Line();
            }
            if (_store.CaptureLook is { } look)
            {
                Item(Words.SystemProxy, _store.CaptureBusy ? null : () => _ = _store.SetSystemProxy(!look.SystemProxy.On), look.SystemProxy.On);
                Item(Words.Tun, _store.CaptureBusy ? null : () => _ = _store.SetTun(!look.Tun.On), look.Tun.On);
                if (!look.Matches) Item(L.F("Parentheses", Words.Button(Control.ConclusionButton.RestoreCapture), look.Tag ?? L.Get("Mismatch")), () => _ = _store.RestoreCapture());
                Line();
            }
        }
        else if (!_store.Status.IsOpen || !_store.Loaded)
        {
            Item(Status, null);
            Line();
        }
        if (_store.Status.IsOpen && _store.Loaded)
        {
            bool running = _store.State == RunState.Running;
            Item(running ? L.Get("Stop") : L.Get("Start"), _store.RunBusy ? null : () => _ = _store.SetRunning(!running));
        }
        Line();
        Item(Words.Text(Control.TextTable.Message, "quit"), _quit);
        if (_store.State == RunState.Running) Item(Words.Text(Control.TextTable.Message, "quit_stop"), _store.RunBusy ? null : _stopAndQuit);

        // Else the menu stays open when the user clicks elsewhere.
        SetForegroundWindow(_window);
        int chosen = TrackPopupMenuEx(menu, 0x0100 | 0x0080 | 0x0002, x, y, _window, 0);
        DestroyMenu(menu);
        if (chosen > 0 && chosen <= _choices.Count) _choices[chosen - 1]();
    }

    /// <summary>For a picture of the menu: opens it where the icon would.</summary>
    public void ShowMenu(int x, int y) => Menu(x, y);
}
