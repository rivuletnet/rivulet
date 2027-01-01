using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>In a page's place while there is no kernel to ask: what is wrong with it, and what gets it running.</summary>
public sealed partial class Unavailable : Grid
{
    private readonly KernelStore _store;
    private readonly ServiceModel _service;
    private readonly FirstRun _first;
    private readonly TextBlock _title = Build.Text("", 20, null, Build.Semibold);
    private readonly TroubleLine _problem = new(HorizontalAlignment.Center) { MaxWidth = 460 };
    private readonly ProgressRing _busy = new() { Width = 26, Height = 26, IsActive = true };
    /// <summary>A kernel mostly answers at once, and a sign that flashes says nothing.</summary>
    private readonly Ticker _late;
    private bool _says, _inSight;
    private readonly ComboBox _start = new() { MinWidth = 180 };
    private readonly Grid _choice;
    private readonly Button _act, _again, _go = new() { Content = L.Get("ContinueSetup"), Style = Build.Style("AccentButtonStyle"), HorizontalAlignment = HorizontalAlignment.Center, Margin = new(0, 8, 0, 0), MinWidth = 132 };
    private readonly TextBlock _label = Build.Text("", 13.5, Theme.OnAccent), _config = Build.Text("", 13.5);
    private readonly Button _with;
    private readonly Ticker _looking;
    private IReadOnlyList<ServiceStart> _starts = [];
    private readonly KernelWait _wait = new();

    /// <param name="resume">Goes on with first use.</param>
    /// <param name="open">Opens the page of the configurations.</param>
    public Unavailable(AppContext app, Action resume, Action open)
    {
        (_store, _service, _first) = (app.Store, app.Service, app.First);
        _title.HorizontalAlignment = HorizontalAlignment.Center;
        _choice = Build.Columns("auto,auto", 12, Build.Text(L.Get("Configuration"), 13.5), _start.Named(L.Get("Configuration"))).Align(HorizontalAlignment.Center);
        _choice.Margin = new(0, 8, 0, 0);
        _act = new() { Style = Build.Style("AccentButtonStyle"), Content = Build.Row(8, Symbol.Administrator.View(14, Theme.OnAccent), _label), HorizontalAlignment = HorizontalAlignment.Center, Margin = new(0, 8, 0, 0), MinWidth = 132 };
        _act.Click += (_, _) => Act();
        _again = Build.Link(L.Get("Reinstall"), () => _ = _service.Replace());
        _again.HorizontalAlignment = HorizontalAlignment.Center;
        _config.MaxWidth = 300;
        _with = new() { Content = Build.Row(8, Build.Text(L.Get("StartupConfiguration"), 13.5, Theme.Caption), _config, Symbol.Right.View(9, Theme.Caption)), HorizontalAlignment = HorizontalAlignment.Center, Height = 36, Margin = new(0, 10, 0, 0) };
        _with.Click += (_, _) => open();
        var body = Build.Column(10, _busy, _title, _problem, _with, _choice, _act, _go, _again).Align(HorizontalAlignment.Center);
        body.Margin = new(0, 0, 0, 60);
        Children.Add(body);
        _go.Click += (_, _) => resume();
        app.Life.Hears(Update, on => _first.Changed += on, on => _first.Changed -= on);
        app.Life.Hears(Update, on => _store.Changed += on, on => _store.Changed -= on);
        app.Life.Hears(Update, on => _service.Changed += on, on => _service.Changed -= on);
        _looking = new(TimeSpan.FromSeconds(2), () =>
        {
            _service.Refresh();
            Update();
        });
        _late = new(TimeSpan.FromMilliseconds(300), () =>
        {
            _says = true;
            Update();
        }, once: true);
        Loaded += (_, _) =>
        {
            _says = false;
            _late.Start();
            Update();
        };
        Unloaded += (_, _) =>
        {
            _looking.Stop();
            _late.Stop();
        };
    }

    /// <summary>Hiding or minimizing the window leaves its controls loaded.</summary>
    public void Watch(bool inSight)
    {
        if (_inSight == inSight) return;
        _inSight = inSight;
        Update();
    }

    private void Act()
    {
        if (_service.Phase == ServicePhase.Missing) _ = _service.Install(_starts[Math.Max(_start.SelectedIndex, 0)]);
        else _ = _service.Start();
    }

    private void Update()
    {
        if (!_inSight || !IsLoaded)
        {
            _looking.Stop();
            return;
        }
        // Keep the last message while it fades out over the returning figures.
        if (_store.State == RunState.Running) return;
        // In standby the kernel itself tells us when it starts again.
        if (_store.Status.IsOpen && _store.Loaded) _looking.Stop();
        else if (!_looking.Runs)
        {
            _looking.Start();
            _service.Refresh();
        }
        static Visibility On(bool on) => on ? Visibility.Visible : Visibility.Collapsed;
        var phase = _service.Phase;
        bool busy = _service.Busy is not null;
        bool open = _store.Status.IsOpen, coming = _wait.Look(DateTime.UtcNow, _store.Status, phase, busy, _service.IsMeantToRest) || open && !_store.Loaded;
        foreach (var part in new FrameworkElement[] { _busy, _title }) part.Opacity = coming && !busy && !_says ? 0 : 1;
        if (open && _store.Loaded)
        {
            // The kernel answers but was told to rest; the toolbar starts it.
            foreach (var part in new FrameworkElement[] { _busy, _choice, _act, _go, _again, _problem }) part.Visibility = Visibility.Collapsed;
            _title.Text = L.Get("Stopped");
            _config.Text = _store.Config?.File.Profile ?? "";
            _with.Visibility = On(_config.Text.Length > 0);
            _with.Tip(_config.Text).Named(L.F("NamedStartupConfiguration", _config.Text));
            return;
        }
        // Without a kernel there is no configuration to open either.
        _with.Visibility = Visibility.Collapsed;
        _busy.Visibility = On(coming);
        _title.Text = _service.Busy switch
        {
            ServiceVerb.Install => L.Get("Installing"), ServiceVerb.Start => L.Get("Starting"), ServiceVerb.Stop => L.Get("Stopping"), ServiceVerb.Uninstall => L.Get("Uninstalling"),
            _ => coming ? L.Get("ConnectingToCore") : phase == ServicePhase.Running ? L.Get("CannotReachTheCore") : ConnectionStatus.Absent,
        };
        _problem.Show(busy ? null : _service.Failed ?? (coming ? null : _service.Silent));

        bool first = !coming && phase == ServicePhase.Missing && _service.CanInstall;
        if (first && !_starts.SequenceEqual(_service.Starts))
        {
            _starts = _service.Starts;
            _start.ItemsSource = _starts.Select(s => s switch { ServiceStart.Leftover => L.Get("LastConfiguration"), ServiceStart.Own => L.Get("CurrentUserSConfiguration"), _ => L.Get("EmptyConfiguration") }).ToList();
            _start.SelectedIndex = 0;
        }
        // Nothing was set up yet: the guide does that, and more.
        bool guided = first && _first.Fresh;
        _go.Visibility = On(guided);
        _choice.Visibility = On(first && !guided && _starts.Count > 1);
        _act.Visibility = On(first && !guided || !coming && phase == ServicePhase.Stopped);
        _label.Text = first ? L.Get("InstallAndStartAction") : L.Get("Start");
        _act.Named(_label.Text);
        _again.Visibility = On(!coming && _service.CanInstall && phase != ServicePhase.Missing);
    }
}
