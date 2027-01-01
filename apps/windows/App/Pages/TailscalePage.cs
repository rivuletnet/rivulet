using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>A tailnet: this device in it, its exit node, and the other devices with how each is reached.</summary>
public sealed partial class TailscalePage : Page
{
    private readonly EndpointsModel _model;
    private readonly EndpointHeading _heading;
    private readonly PeerList<TailscalePeer> _list;
    private readonly PeerInspector _inspector;
    private readonly Button _login, _copyLink, _exit, _restore, _more, _filter;
    private readonly TextBlock _exitName = Build.Text("", 12.5), _exitLabel = Build.Text(L.Get("ExitNode"), 12.5, Theme.Caption);
    private readonly FrameworkElement _exitWarning = Symbol.WarningFilled.View(13, Theme.Reject);
    private readonly ProgressRing _starting = new() { Width = 18, Height = 18, MinWidth = 0, MinHeight = 0 };
    private readonly StackPanel _exits, _logins;
    private readonly Details _facts = new();
    private readonly Border _factsPanel;
    private readonly Ticker _clock;
    private string _name = "";
    private bool _exitOnly;

    public TailscalePage(AppContext app) : base(app)
    {
        _model = app.Endpoints;
        _more = Build.IconButton(Symbol.Info, L.Get("LocalNetworkDetails"), () =>
        {
            _factsPanel!.Visibility = _factsPanel.Visibility == Visibility.Visible ? Visibility.Collapsed : Visibility.Visible;
        }, 13, 22);
        _login = new Button { Content = Words.Text(TextTable.Button, "login"), Style = Build.Style("AccentButtonStyle") };
        _login.Click += (_, _) => _ = _model.LogIn(_name);
        _copyLink = new Button { Content = L.Get("CopyLink") };
        _copyLink.Click += (_, _) =>
        {
            if (Status?.LoginUrl is { } url) Build.Copy(url);
        };
        _logins = Build.Row(8, _starting, _copyLink, _login);
        _exit = Build.Quiet(Build.Row(7, Signs.Site.View(13, Theme.T2), _exitName, Symbol.Expand.View(9, Theme.T2)), null, 11);
        _exit.Height = 32;
        _exit.Margin = new(0);
        _exit.Click += (_, _) => Exits().ShowAt(_exit);
        _exitName.MaxWidth = 150;
        _restore = Build.Link("", () =>
        {
            if (Status is { } s) _ = _model.RestoreExit(s);
        });
        _restore.HorizontalAlignment = HorizontalAlignment.Right;
        _exits = Build.Column(2, Build.Row(8, _exitWarning, _exitLabel, _exit), _restore);
        _exits.VerticalAlignment = VerticalAlignment.Center;
        _heading = new(Signs.Tailscale, _more, new Grid { Children = { _exits, _logins.Align(HorizontalAlignment.Right) } }, () => EndpointDialog.Edit(this, app, _name));

        _filter = Build.IconButton(Symbol.Filter, L.Get("FilterDevices"), null, 13);
        _filter.Click += (_, _) => new MenuFlyout
        {
            Items =
            {
                Build.Toggle(L.Get("EligibleExitNodes"), _exitOnly, on =>
                {
                    _exitOnly = on;
                    Fill();
                }),
            },
        }.ShowAt(_filter);
        _inspector = new(_model, () => _list!.CloseInspector());
        _list = new(L.Get("Devices"), [PeerScope.All, PeerScope.Online, PeerScope.Direct, PeerScope.Relay, PeerScope.Offline],
            room => new PeerRow(_model, () => Status, room), p => p.Id, _inspector, _filter, Menu);
        _list.Changed += Fill;
        _list.Cleared += () => _exitOnly = false;
        _factsPanel = new()
        {
            Child = new ScrollViewer { Content = _facts, Padding = new(16, 12, 16, 12), MaxHeight = 168 }, Visibility = Visibility.Collapsed,
            Style = Build.Style("Card"), Margin = new(0, 12, 0, 0),
        };
        Padding = new(18, 14, 18, 18);
        Children.Add(Build.Rows("auto,auto,*", 0, _heading, _factsPanel, _list.Margin(0, 16, 0, 0)));
        _clock = new(TimeSpan.FromSeconds(3), () => _ = _model.Refresh());
    }

    private TailscaleStatus? Status => _model.Tailnet(_name);

    /// <param name="target">The endpoint's name.</param>
    protected override void Open(object? target)
    {
        string name = target as string ?? _name;
        if (name != _name)
        {
            _name = name;
            _exitOnly = false;
            _list.Selected = null;
            _list.Scope = PeerScope.All;
            _list.Search = "";
        }
        _model.Changed += Fill;
        _clock.Start();
        _ = _model.Refresh();
        Fill();
    }

    protected override void Close()
    {
        _model.Changed -= Fill;
        _clock.Stop();
    }

    public override void Find() => _list.Find();

    private void Fill()
    {
        var s = Status;
        bool running = s?.State == TailscaleState.Running;
        var tone = s is null ? Theme.T4 : s.Error is not null ? Theme.Danger : running ? Theme.Ok : s.State == TailscaleState.Unknown ? Theme.T4 : Theme.Temporary;
        _heading.Show(running && s!.Node is { } node ? TailnetText.Short(node.Name, s.MagicDnsSuffix) : s is null ? L.Get("NotStarted") : TailnetText.State(s.State),
            tone, running ? s!.Node?.Addresses.FirstOrDefault() : null, running ? s!.MagicDnsSuffix : null, s is null ? null : TailnetText.Error(s), s?.Error);
        _more.Visibility = running ? Visibility.Visible : Visibility.Collapsed;
        if (!running) _factsPanel.Visibility = Visibility.Collapsed;
        else _facts.Show([new(Words.Kind(ConclusionObjectKind.Device), [.. TailnetText.Facts(s!).Select(f => new Detail(f.Name, f.Value, Copy: f.Name is "IPv4" or "IPv6"))])]);

        bool waiting = s?.State == TailscaleState.NeedsLogin;
        _logins.Visibility = waiting || s?.State == TailscaleState.Starting ? Visibility.Visible : Visibility.Collapsed;
        _login.Visibility = waiting ? Visibility.Visible : Visibility.Collapsed;
        _copyLink.Visibility = waiting && s!.LoginUrl is not null ? Visibility.Visible : Visibility.Collapsed;
        _starting.IsActive = s?.State == TailscaleState.Starting;
        ShowExit(running ? s : null);

        var peers = (s?.Peers ?? []).Where(p => (!_exitOnly || p.ExitNode) && TailnetText.Matches(p, _list.Search))
            .OrderBy(p => p.Online == true ? 0 : 1).ThenBy(p => p.Name, StringComparer.CurrentCultureIgnoreCase);
        _list.Visibility = running || s?.Peers.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        _list.Filtered = _exitOnly;
        Symbols.Paint((FrameworkElement)_filter.Content, _exitOnly ? Theme.AccentText : Theme.T2);
        _list.Show(new(peers, _list.Scope, p => p.Online, p => p.Path), s?.Peers.Count ?? 0);
        if (s?.Peers.FirstOrDefault(p => p.Id == _list.Selected) is { } chosen) _inspector.Show(s, chosen);
    }

    private void ShowExit(TailscaleStatus? s)
    {
        string? current = s is null ? null : ExitNodes.Current(s), before = s is null ? null : ExitNodes.Restorable(s);
        _exits.Visibility = s is not null && (current is not null || before is not null || ExitNodes.Options(s).Count > 0) ? Visibility.Visible : Visibility.Collapsed;
        _exitName.Text = current ?? L.Get("DoNotUse");
        AutomationProperties.SetName(_exit, L.F("CurrentExitNode", _exitName.Text));
        _exitWarning.Visibility = current is not null && s!.ExitNode is { Usable: false } ? Visibility.Visible : Visibility.Collapsed;
        ToolTipService.SetToolTip(_exitWarning, s?.ExitNode?.Problem);
        _restore.Visibility = before is null ? Visibility.Collapsed : Visibility.Visible;
        ((TextBlock)_restore.Content).Text = L.F("RestoreNamed", before);
        ((TextBlock)_restore.Content).FontSize = 12;
    }

    private MenuFlyout Exits()
    {
        var menu = new MenuFlyout();
        if (Status is not { } s) return menu;
        var used = ExitNodes.CurrentPeer(s);
        void Add(string text, TailscalePeer? peer, bool on)
        {
            var item = new RadioMenuFlyoutItem { Text = text, GroupName = "exit", IsChecked = on };
            item.Click += (_, _) => _ = _model.ChooseExit(peer, s);
            menu.Items.Add(item);
        }
        Add(L.Get("DoNotUse"), null, ExitNodes.Current(s) is null);
        menu.Items.Add(new MenuFlyoutSeparator());
        foreach (var p in ExitNodes.Options(s)) Add(TailnetText.Short(p.Name, s.MagicDnsSuffix), p, p.Id == used?.Id);
        return menu;
    }

    private MenuFlyout Menu(TailscalePeer p)
    {
        var menu = new MenuFlyout();
        if (Status is not { } s) return menu;
        bool probing = _model.Ping(_name, p) is { Running: true };
        menu.Items.Add(probing ? Build.Item(L.Get("StopProbing"), () => _model.StopProbe(_name, p), Symbol.Stop) : Build.Item(L.Get("ProbePath"), () =>
        {
            _list.Selected = p.Id;
            _ = _model.Probe(_name, p);
        }, Symbol.Speed, s.State == TailscaleState.Running));
        if (p is { ExitNode: true, ExitNodeInUse: not true }) menu.Items.Add(Build.Item(L.Get("UseAsExitNode"), () => _ = _model.ChooseExit(p, s), Signs.Site, p.Online != false));
        menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(Build.Item(L.Get("CopyAddress"), () => Build.Copy(p.Addresses.FirstOrDefault() ?? ""), Symbol.Copy, p.Addresses.Count > 0));
        menu.Items.Add(Build.Item(L.Get("CopyName"), () => Build.Copy(p.Name)));
        return menu;
    }

    internal static Symbol Device(string os) => os.ToLowerInvariant() switch
    {
        "ios" or "android" => Signs.Phone, "ipados" => Signs.Tablet, "macos" or "darwin" => Signs.Laptop, "windows" => Signs.Desktop,
        "linux" or "freebsd" or "openbsd" => Signs.Server, _ => Signs.Computer,
    };

    internal static Tint Tone(TailscalePeer p) => p.Online != true ? Theme.T3 : p.Path switch
    {
        TailscalePath.Direct => Theme.Ok.Mix(Theme.T1, 0.34, 0.1), TailscalePath.Relay => Theme.Warning, _ => Theme.T3,
    };
}

/// <summary>A device of the tailnet: what it is, its roles, and how it is reached.</summary>
public sealed partial class PeerRow : Grid, IRow<TailscalePeer>
{
    private readonly EndpointsModel _model;
    private readonly Func<TailscaleStatus?> _status;
    private readonly PeerList<TailscalePeer>.Room _room;
    private readonly Grid _icon = new();
    private readonly TextBlock _name = Build.Text("", 13, null, Build.Medium), _line = Build.Text("", 11.5, Theme.Caption), _way = Build.Text("", 12.5), _latency = Build.Text("", 12.5);
    private readonly FrameworkElement _exit = Signs.Site.View(11, Theme.T3), _subnet = Signs.Node.View(12, Theme.T3);
    private readonly PeerTraffic _traffic = new();
    private readonly StackPanel _reach;
    private readonly Grid _place = new() { VerticalAlignment = VerticalAlignment.Center };
    private Symbol? _symbol;

    public PeerRow(EndpointsModel model, Func<TailscaleStatus?> status, PeerList<TailscalePeer>.Room room)
    {
        (_model, _status, _room) = (model, status, room);
        Height = 46;
        var names = Build.Column(1, Build.Row(6, _name, _exit, _subnet), _line);
        names.VerticalAlignment = VerticalAlignment.Center;
        _latency.TextAlignment = TextAlignment.Right;
        _reach = Build.Row(8, _way, _latency);
        _reach.HorizontalAlignment = HorizontalAlignment.Right;
        _place.Children.Add(_reach);
        var row = Build.Columns("24,*,auto,auto", 12, _icon, names, _traffic, _place);
        row.Margin = new(8, 0, Build.Bar, 0);
        Children.Add(row);
    }

    public void Show(TailscalePeer p)
    {
        if (_status() is not { } s) return;
        var symbol = TailscalePage.Device(p.Os);
        if (symbol != _symbol)
        {
            _symbol = symbol;
            _icon.Children.Clear();
            _icon.Children.Add(symbol.View(symbol.Beside(16), Theme.T2));
        }
        double room = _room.Width;
        _name.Text = TailnetText.Short(p.Name, s.MagicDnsSuffix);
        _name.Foreground = (p.Online == true ? Theme.T1 : Theme.T2).Brush;
        _line.Text = room < 420 ? p.Addresses.FirstOrDefault() ?? "" : Words.Join(TailnetText.System(p), p.Addresses.FirstOrDefault());
        _exit.Visibility = p.ExitNode ? Visibility.Visible : Visibility.Collapsed;
        Symbols.Paint(_exit, p.ExitNodeInUse == true ? Theme.AccentText : Theme.T3);
        ToolTipService.SetToolTip(_exit, p.ExitNodeInUse == true ? L.Get("ExitNodeInUse") : L.Get("CanBeAnExitNode"));
        string? subnets = TailnetText.Subnets(p);
        _subnet.Visibility = subnets is null ? Visibility.Collapsed : Visibility.Visible;
        ToolTipService.SetToolTip(_subnet, subnets);
        _traffic.Visibility = room >= 640 && p.RxBytes is not null ? Visibility.Visible : Visibility.Collapsed;
        _traffic.Show(p.RxBytes, p.TxBytes);
        _reach.Orientation = room < 420 ? Orientation.Vertical : Orientation.Horizontal;
        _reach.Spacing = room < 420 ? 1 : 8;
        _place.MinWidth = room < 420 ? 0 : 168;
        _latency.Width = room < 420 ? double.NaN : 58;
        _way.HorizontalAlignment = _latency.HorizontalAlignment = HorizontalAlignment.Right;
        if (_model.Ping(s.Name, p) is { Running: true } ping)
        {
            _way.Text = L.F("Probing", ping.Samples.Count + 1, PeerPing.Limit);
            _way.Foreground = Theme.AccentText.Brush;
            _latency.Text = ping.Answer is { } r ? Format.Ms(r.LatencyMs) : "";
        }
        else
        {
            _way.Text = p.Online == false ? TailnetText.LastOnline(p, Clock.Now) : TailnetText.Path(p);
            _way.Foreground = TailscalePage.Tone(p).Brush;
            _latency.Text = p is { Online: true, Path: TailscalePath.Direct or TailscalePath.Relay, LatencyMs: { } ms } ? Format.Ms(ms) : "";
        }
        _latency.Visibility = p.Online == true ? Visibility.Visible : Visibility.Collapsed;
        AutomationProperties.SetName(this, L.F("PeerSummary", _name.Text, _line.Text, _way.Text, _latency.Text).TrimEnd());
    }
}

/// <summary>A device in full: addresses, path and probes, the device itself, and its place as an exit node.</summary>
public sealed partial class PeerInspector : StackPanel
{
    private readonly EndpointsModel _model;
    private readonly TextBlock _name = Build.Text("", 17, null, Build.Semibold), _line = Build.Text("", 12, Theme.Caption), _probeText = Build.Text("", 12), _using = Build.Text(L.Get("CurrentlyUsing"), 12.5, Theme.AccentText);
    private readonly Details _details = new();
    private readonly Button _probe = new(), _exit = new();
    private readonly StackPanel _path, _exitRow, _samples = Build.Column(3);
    private TailscaleStatus? _status;
    private TailscalePeer? _peer;

    public PeerInspector(EndpointsModel model, Action close)
    {
        _model = model;
        Spacing = 18;
        _name.IsTextSelectionEnabled = true;
        Children.Add(Build.Columns("*,auto", 8, Build.Column(3, _name, _line), Build.IconButton(Symbol.Close, L.Get("Close"), close, 11, 28).Align(HorizontalAlignment.Right, VerticalAlignment.Top)));
        Children.Add(_details);
        _probe.Click += (_, _) =>
        {
            if (_status is not { } s || _peer is not { } p) return;
            if (_model.Ping(s.Name, p) is { Running: true }) _model.StopProbe(s.Name, p); else _ = _model.Probe(s.Name, p);
        };
        _path = Build.Column(8, Build.Columns("auto,*", 10, _probe, _probeText), _samples);
        _exit.Click += (_, _) =>
        {
            if (_status is not { } s || _peer is not { } p) return;
            _ = _model.ChooseExit(p.ExitNodeInUse == true ? null : p, s);
        };
        _exitRow = Build.Row(10, _exit, _using);
    }

    public void Show(TailscaleStatus s, TailscalePeer p)
    {
        (_status, _peer) = (s, p);
        ulong now = Clock.Now;
        string name = TailnetText.Short(p.Name, s.MagicDnsSuffix);
        _name.Text = name;
        _line.Text = Words.Join(TailnetText.System(p), p.Hostname.Length > 0 && p.Hostname != name ? p.Hostname : null);
        List<Detail> addresses = [.. p.Addresses.Select(a => new Detail(a.Contains(':') ? "IPv6" : "IPv4", a, Copy: true)), new("MagicDNS", p.Name, Copy: true)];
        List<Detail> path = [new(L.Get("Method"), TailnetText.Path(p), TailscalePage.Tone(p))], device = [];
        if (p.DirectAddress is { } direct) path.Add(new(Words.Kind(ConclusionObjectKind.Endpoint), direct, Copy: true));
        if (p is { Online: true, LatencyMs: { } ms }) path.Add(new(L.Get("Latency"), Format.Ms(ms)));
        if (p.LastHandshakeMs is { } shaken) path.Add(new(L.Get("LastHandshake"), Format.Ago(shaken, now)));
        if (p.RxBytes is { } received) path.Add(new(L.Get("Accept"), Format.Bytes(received)));
        if (p.TxBytes is { } sent) path.Add(new(L.Get("SendAction"), Format.Bytes(sent)));
        if (p.Version is { } version) device.Add(new("Tailscale", TailnetText.Version(version)));
        if (p.Tags.Count > 0) device.Add(new(L.Get("Tags"), string.Join("  ", p.Tags)));
        if (TailnetText.Subnets(p) is { } subnets) device.Add(new(L.Get("Subnets"), subnets));
        if (p.Online != true && p.LastSeenMs is { } seen) device.Add(new(L.Get("LastOnline"), Format.Ago(seen, now)));
        if (p.KeyExpiryMs is { } expiry) device.Add(new(L.Get("KeyExpires"), Format.Date(expiry)));
        List<DetailSection> sections = [new(L.Get("Address"), addresses), new(L.Get("Path"), path, _path)];
        if (device.Count > 0) sections.Add(new(L.Get("Devices"), device));
        if (p.ExitNode) sections.Add(new(L.Get("ExitNode"), [], _exitRow));
        _details.Show(sections);

        var ping = _model.Ping(s.Name, p);
        _probe.Content = ping is { Running: true } ? L.Get("Stop") : ping is null ? L.Get("ProbePath") : L.Get("ProbeAgain");
        _probe.IsEnabled = s.State == TailscaleState.Running;
        _probeText.Text = ping?.Text ?? "";
        _probeText.Foreground = (ping is { Running: false, Answer: null } ? Theme.Danger : Theme.T2).Brush;
        ShowSamples(ping?.Samples ?? []);
        _using.Visibility = p.ExitNodeInUse == true ? Visibility.Visible : Visibility.Collapsed;
        _exit.Content = p.ExitNodeInUse == true ? L.Get("DoNotUse") : L.Get("UseAsExitNode");
        _exit.IsEnabled = p.Online != false || p.ExitNodeInUse == true;
    }

    private void ShowSamples(IReadOnlyList<TailscalePingResult?> samples)
    {
        // Samples only get added to; a new run starts over.
        if (_samples.Children.Count > samples.Count) _samples.Children.Clear();
        for (int i = _samples.Children.Count; i < samples.Count; i++)
        {
            var r = samples[i];
            var number = Build.Text($"{i + 1}", 11.5, Theme.T3);
            number.HorizontalAlignment = HorizontalAlignment.Right;
            _samples.Children.Add(Build.Columns("18,*,auto", 8, number,
                Build.Text(r is null ? Words.Word("io_kind", "timed out") : PeerPing.Way(r), 11.5, r is null || r.DirectAddress is null ? Theme.Warning : Theme.T2),
                Build.Text(r is null ? "" : Format.Ms(r.LatencyMs), 11.5, Theme.T2)));
        }
        _samples.Visibility = samples.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
    }
}
