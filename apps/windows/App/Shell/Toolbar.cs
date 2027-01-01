using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Rivulet.App;

/// <summary>The kernel's controls at the right end of the title bar: what happened, the mode, what is taken over, start and stop.</summary>
public sealed partial class Toolbar : StackPanel
{
    private readonly KernelStore _store;
    private readonly Button _mode, _capture;
    private readonly TextBlock _modeLabel = Build.Text("", 13), _captureLabel = Build.Text(L.Get("TrafficCapture"), 13);
    private readonly FrameworkElement _flag = Symbol.WarningFilled.View(12, Theme.Reject);
    private readonly RunButton _run;
    private readonly ActivityButton _activity;

    /// <summary>How far what happened stands from what is taken over, while both are there.</summary>
    private double? _apart;
    /// <summary>Whether there is a mode to choose now. The button takes a moment to go.</summary>
    private bool _modes;

    /// <summary>The user looks at what happened.</summary>
    public event Action? HistoryOpens { add => _activity.Opens += value; remove => _activity.Opens -= value; }

    public Toolbar(AppContext app)
    {
        var store = _store = app.Store;
        Orientation = Orientation.Horizontal;
        Spacing = 4;
        VerticalAlignment = VerticalAlignment.Center;
        _modeLabel.MaxWidth = 124;
        _mode = Build.MenuButton(_modeLabel, () => ModeMenu(new(), _store));
        _mode.Visibility = Visibility.Collapsed;
        _capture = Build.MenuButton(Build.Row(5, _flag, _captureLabel), CaptureMenu);
        _run = new(store, app.Life);
        Children.Add(_activity = new(app));
        Children.Add(_mode);
        Children.Add(_capture);
        Children.Add(_run.Margin(8, 0, 0, 0));
        app.Life.Hears(Update, on => store.Changed += on, on => store.Changed -= on);
        SizeChanged += (_, _) => MakeRoom();
        Update();
    }

    /// <summary>The mode comes and goes with the configuration: what is beside it goes to its new place, the rest stands where it is.</summary>
    private void MakeRoom()
    {
        double? was = _apart;
        _apart = _activity.Visibility == Visibility.Visible && _capture.Visibility == Visibility.Visible ? _capture.ActualOffset.X - _activity.ActualOffset.X : null;
        if (was is not { } before || _apart is not { } now || before == now) return;
        // The mode shows once there is room for it: the two are never over each other.
        if (now > before) Motion.Fade(_mode, 0, 0);
        Motion.Across(_activity, 0, 0.2, () =>
        {
            // The title bar asks where the controls are when it is laid out.
            InvalidateArrange();
            Motion.Fade(_mode, 1, 0.12);
        }, now - before + Motion.Off(_activity, true));
    }

    public static MenuFlyout ModeMenu(MenuFlyout menu, KernelStore store)
    {
        foreach (string mode in store.Modes)
        {
            var item = new RadioMenuFlyoutItem { Text = Words.Mode(mode), GroupName = "mode", IsChecked = mode == store.Mode };
            item.Click += (_, _) => _ = store.SetMode(mode);
            menu.Items.Add(item);
        }
        return menu;
    }

    private MenuFlyout CaptureMenu()
    {
        var menu = new MenuFlyout();
        if (_store.CaptureLook is not { } look) return menu;
        menu.Items.Add(Build.Toggle(Words.SystemProxy, look.SystemProxy.On, on => _ = _store.SetSystemProxy(on)));
        menu.Items.Add(Build.Toggle(Words.Tun, look.Tun.On, on => _ = _store.SetTun(on)));
        menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(Build.Item(L.Get("SystemProxyOptions"), () => new ProxyOptions(_store).ShowAt(_capture)));
        if (!look.Matches)
            menu.Items.Add(Build.Item(L.F("Parentheses", Words.Button(Rivulet.Control.ConclusionButton.RestoreCapture), look.Tag ?? L.Get("Mismatch")), () => _ = _store.RestoreCapture(), Symbol.Warning));
        return menu;
    }

    private void Update()
    {
        bool running = _store.State == RunState.Running;
        var look = _store.CaptureLook;
        bool modes = running && _store.Runtime is not null && _store.Modes.Count > 1;
        if (modes)
        {
            _modeLabel.Text = Words.Mode(_store.Mode);
            AutomationProperties.SetName(_mode, L.Get("RoutingModeLabel") + _modeLabel.Text);
        }
        if (modes != _modes)
        {
            _modes = modes;
            if (modes && _mode.Visibility == Visibility.Visible) Motion.Fade(_mode, 1, 0.12);
            else if (modes) _mode.Visibility = Visibility.Visible;
            // Its place closes once it is gone; with all the others it goes at once.
            else Motion.Fade(_mode, 0, running && look is not null ? 0.12 : 0, () =>
            {
                _mode.Visibility = Visibility.Collapsed;
                Motion.Fade(_mode, 1, 0);
            });
        }
        _capture.Visibility = running && look is not null ? Visibility.Visible : Visibility.Collapsed;
        _capture.IsEnabled = !_store.CaptureBusy;
        _flag.Visibility = look is { Matches: false } ? Visibility.Visible : Visibility.Collapsed;
        if (look is not null) _capture.Tip(string.Join("\n", new[] { look.Status(_store.CaptureBusy), look.Tag, look.Reason }.Where(s => s is not null)));
    }
}

/// <summary>Start or stop. Starting is the one thing to do then, so it is filled.</summary>
public sealed partial class RunButton : Grid
{
    private readonly KernelStore _store;
    private readonly Button _button;
    private readonly FontIcon _sign = new() { FontSize = 12, IsTextScaleFactorEnabled = false };
    private readonly ProgressRing _busy = new() { Width = 14, Height = 14, MinWidth = 0, MinHeight = 0, IsActive = false };
    private readonly TextBlock _label = new() { FontSize = 13 };

    public RunButton(KernelStore store, Lifetime life)
    {
        _store = store;
        VerticalAlignment = VerticalAlignment.Center;
        _button = new() { Content = Build.Row(8, _sign, _busy, _label), Padding = new(12, 0, 12, 0), Height = 32 };
        _button.Click += (_, _) => _ = store.SetRunning(store.State != RunState.Running);
        Children.Add(_button);
        life.Hears(Update, on => store.Changed += on, on => store.Changed -= on);
        Update();
    }

    private void Update()
    {
        // Until there is a kernel that said whether it runs, there is nothing here to press.
        Visibility = _store.Status.IsOpen && _store.Loaded ? Visibility.Visible : Visibility.Collapsed;
        bool running = _store.State == RunState.Running, busy = _store.RunBusy;
        _button.Style = Build.Style(running ? "DefaultButtonStyle" : "AccentButtonStyle");
        _sign.Glyph = (running ? Symbol.Stop : Symbol.Play).Font;
        _sign.Visibility = busy ? Visibility.Collapsed : Visibility.Visible;
        _busy.Visibility = busy ? Visibility.Visible : Visibility.Collapsed;
        _busy.IsActive = busy;
        _label.Text = running ? L.Get("Stop") : L.Get("Start");
        _button.IsEnabled = !busy;
        AutomationProperties.SetName(_button, _label.Text);
    }
}

/// <summary>The local proxy the system can be pointed at: whether it listens, its port and which inbound.</summary>
public sealed partial class ProxyOptions : Flyout
{
    private readonly KernelStore _store;
    private readonly StackPanel _body = Build.Column(12);

    private (ulong Generation, string? Target)? _shown;

    public ProxyOptions(KernelStore store)
    {
        _store = store;
        this.Grounded();
        Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.Bottom;
        _body.Width = 272;
        _body.Padding = new(18, 14, 18, 16);
        Content = _body;
        store.Changed += Fill;
        Closed += (_, _) =>
        {
            store.Changed -= Fill;
            _ = store.ProxyPort.Finish();
        };
        Fill();
    }

    private void Fill()
    {
        if (_store.Device is not { } snapshot) { _shown = null; _body.Children.Clear(); return; }
        var device = snapshot.Settings;
        int? port = DeviceShape.ProxyPortOf(device);
        var inbounds = DeviceShape.ProxyInbounds(device);
        var desired = _store.Capture?.Desired;
        string? target = desired is { SystemProxy: true } ? desired.Inbound ?? inbounds.FirstOrDefault() : null;
        if (_shown == (snapshot.Generation, target)) return;
        _shown = (snapshot.Generation, target);
        _body.Children.Clear();
        var toggle = new ToggleSwitch { IsOn = port is not null, OnContent = "", OffContent = "", MinWidth = 0, IsEnabled = target is null || target != DeviceShape.ProxyName(device) };
        toggle.Named(L.Get("LocalProxy"));
        toggle.Toggled += (_, _) => _ = _store.ProxyPort.Finish(toggle.IsOn);
        _body.Children.Add(Build.Columns("*,auto", 12, Build.Text(L.Get("LocalProxy")), toggle));
        if (port is { } p)
        {
            var field = new PortField(_store.ProxyPort, toggle, 110);
            field.Fill(p);
            _body.Children.Add(Build.Columns("*,auto", 12, Build.Text(L.Get("Port")), field.Box));
        }
        if (target is null || inbounds.Count < 2) return;
        var pick = new ComboBox { ItemsSource = inbounds, SelectedItem = target, MinWidth = 110 };
        pick.Named(L.Get("ListenOn"));
        pick.SelectionChanged += (_, _) =>
        {
            if (pick.SelectedItem is string name && name != target) _ = _store.PointSystemProxy(name);
        };
        _body.Children.Add(Build.Columns("*,auto", 12, Build.Text(L.Get("ListenOn")), pick));
    }
}
