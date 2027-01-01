using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;
using Microsoft.UI.Xaml.Shapes;
using Microsoft.Windows.Storage.Pickers;
using Rivulet.Control;
using Windows.ApplicationModel.DataTransfer;
using Windows.System;
using Path = System.IO.Path;

namespace Rivulet.App;

/// <summary>First use: the steps on the window's material, the one being done on a page's ground beside them.</summary>
public sealed partial class GuideView : Grid
{
    private const double Bar = 48;

    private readonly AppContext _app;
    private readonly FirstRun _first;
    private readonly KernelStore _store;
    private readonly GuideSteps _steps = new();
    private readonly Button _later;
    private readonly TextBlock _title = Build.Text("", 24, null, Build.Semibold);
    private readonly InfoBar _error = new() { Severity = InfoBarSeverity.Error, IsClosable = false };
    private readonly HyperlinkButton _why = new() { Content = L.Get("Reason") };
    private readonly ScrollViewer _scroll;
    private readonly GuideImport _import;
    private readonly GuideConnect _connect;
    private readonly GuideUse _use;
    /// <summary>In place of the steps while it is not known yet whether they are needed.</summary>
    private readonly ProgressRing _waiting = Build.Reading(24);
    private readonly Ticker _looking;
    private readonly Grid _body;
    private bool _open, _busy;
    private FirstStep? _step;

    public GuideView(AppContext app)
    {
        (_app, _first, _store) = (app, app.First, app.Store);
        ColumnDefinitions.Add(new() { Width = new(L.Language == "ru" ? 264 : 220) });
        ColumnDefinitions.Add(new());
        var wash = new Wash { Choice = app.Preferences.Wash, Reach = WashReach.Near };
        app.Life.Hears(() => { wash.Choice = app.Preferences.Wash; }, on => app.Preferences.Washed += on, on => app.Preferences.Washed -= on);
        Children.Add(new Border { Style = Build.Style("Ground"), Child = wash }.At(column: 1));

        var icon = new Image { Width = 60, Height = 60, Margin = new(-3, 0, 0, 0), HorizontalAlignment = HorizontalAlignment.Left, Source = new BitmapImage(new(Path.Combine(System.AppContext.BaseDirectory, "Assets", "Rivulet.ico"))) };
        _later = Build.Link(L.Get("Later"), _first.Later);
        _later.HorizontalAlignment = HorizontalAlignment.Left;
        var side = Build.Rows("auto,*,auto", 0, Build.Column(12, icon, Build.Text("Rivulet", 23, null, Build.Semibold), _steps.Margin(0, 24, 0, 0)), new Border(), _later);
        side.Margin = new(32, Bar, 12, 28);
        Children.Add(side);

        _import = new(app);
        _connect = new(app);
        _use = new(app);
        _why.Click += (_, _) =>
        {
            _open = true;
            Say();
        };
        // In the middle as long as there is room; once there is not, what is above the buttons scrolls and they stay.
        _scroll = new()
        {
            Content = Build.Column(20, _title, _error, _import, _connect, _use), HorizontalScrollMode = ScrollMode.Disabled, VerticalScrollBarVisibility = ScrollBarVisibility.Auto, IsTabStop = true, UseSystemFocusVisuals = false,
            // Room for the scroll bar beside the cards.
            Padding = new(0, 0, 16, 0), Margin = new(0, 0, -16, 0),
        };
        _body = Build.Rows("*,auto", 0, _scroll, new Grid { Children = { _connect.Actions, _use.Actions } });
        _body.MaxWidth = 548;
        _body.VerticalAlignment = VerticalAlignment.Center;
        _body.Margin = new(34, Bar, 34, 26);
        Children.Add(_body.At(column: 1));
        Children.Add(_waiting.Named(L.Get("ConnectingToCore")).At(column: 1));
        _looking = new(TimeSpan.FromSeconds(2), () =>
        {
            app.Service.Refresh();
            _first.Look();
        });
        app.Life.Ends(_looking.Stop);
        AutomationProperties.SetLiveSetting(_error, AutomationLiveSetting.Assertive);
        app.Life.Hears(Update, on => _first.Changed += on, on => _first.Changed -= on);
        app.Life.Hears(Update, on => _store.Changed += on, on => _store.Changed -= on);
        app.Life.Hears(Update, on => app.Service.Changed += on, on => app.Service.Changed -= on);
        app.Life.Hears(Update, on => app.Endpoints.Changed += on, on => app.Endpoints.Changed -= on);
        Update();
    }

    /// <summary>The keyboard comes here.</summary>
    public void Take() => DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, () =>
    {
        if (!_first.Shown) return;
        if (_first.Step == FirstStep.Import) _import.Take(); else if (_first.Step == FirstStep.Connect) _connect.Take(); else _use.Take();
    });

    private void Say()
    {
        string? error = _first.Error, why = _first.Why;
        // What the kernel refused with is its own words, for whoever asks.
        if (error is null && _first is { Step: FirstStep.Use, Busy: false, Confirmed: false } && (_store.ActionError ?? _store.CaptureLook?.Reason) is { } refused)
            (error, why) = (_first.Ways == (false, false) ? L.Get("TrafficCaptureIsStillOnTryAgain") : L.F("CouldNotEnableTryAgain", CaptureLook.Label(_first.Ways.SystemProxy, _first.Ways.Tun), (_first.Ways.Tun && L.Language == "zh" ? " " : "")), refused);
        _error.Message = error is null ? "" : _open && why is not null ? $"{error}\n{why}" : error;
        _error.ActionButton = why is not null && !_open ? _why : null;
        _error.IsOpen = error is not null;
        _error.Visibility = error is null ? Visibility.Collapsed : Visibility.Visible;
        if (error is null) _open = false;
    }

    private void Update()
    {
        static Visibility On(bool on) => on ? Visibility.Visible : Visibility.Collapsed;
        _waiting.IsActive = _first.Awaited;
        _waiting.Visibility = On(_first.Awaited);
        _steps.Visibility = _body.Visibility = On(!_first.Awaited);
        if (_first.Awaited != _looking.Runs)
        {
            if (_first.Awaited) _looking.Start(); else _looking.Stop();
        }
        if (_first.Awaited) _later.Visibility = Visibility.Collapsed;
        if (!_first.Shown) return;
        var step = _first.Step;
        // A button that is disabled hands the keyboard to the next one, and that one leaves the guide.
        bool ended = _busy && !_first.Busy;
        if (!_busy && _first.Busy) _scroll.Focus(FocusState.Programmatic);
        _busy = _first.Busy;
        _steps.Show(step, _first.Confirmed);
        _later.Visibility = On(step != FirstStep.Use);
        _title.Text = step switch
        {
            FirstStep.Import => L.Get("WhereWouldYouLikeToStart"),
            FirstStep.Connect => L.Get("ConnectToTheNetwork"),
            _ => _first.Confirmed ? _first.IsDead ? L.Get("NoResponseFromNode") : L.Get("Connected") : _first.Busy || _store.CaptureBusy ? L.Get("Connecting") : L.Get("NotConnected"),
        };
        Say();
        _import.Visibility = On(step == FirstStep.Import);
        _connect.Visibility = _connect.Actions.Visibility = On(step == FirstStep.Connect);
        _use.Visibility = _use.Actions.Visibility = On(step == FirstStep.Use);
        if (step == FirstStep.Import) _import.Show();
        else if (step == FirstStep.Connect) _connect.Show(); else _use.Show();
        if (_step != step)
        {
            _step = step;
            _scroll.ChangeView(null, 0, null, true);
            Take();
        }
        else if (ended) Take();
        if (_first.TakeFollowing()) DispatcherQueue.TryEnqueue(() => JoinDialog.Show(this, _app, null));
    }

    /// <summary>A line of a card that leads somewhere.</summary>
    /// <param name="end">What it ends in instead of the arrow.</param>
    internal static Button Line(Symbol symbol, string title, string? detail, Action act, double height, FrameworkElement? end = null)
    {
        var words = Build.Column(2, Build.Text(title, 14, null, Build.Medium));
        if (detail is not null) words.Children.Add(Build.Text(detail, 12.5, Theme.Caption).Whole());
        words.VerticalAlignment = VerticalAlignment.Center;
        var button = Build.Quiet(Build.Columns("26,*,auto", 12, symbol.View(18, Theme.AccentText), words, end ?? Symbol.Right.View(10, Theme.T3)), act, 14);
        (button.Margin, button.MinHeight) = (new(0), height);
        return button;
    }
}

/// <summary>The three steps, with a mark on the ones that are done.</summary>
public sealed partial class GuideSteps : UserControl
{
    private static readonly string[] Names = [L.Get("ImportConfigurationTitle"), L.Get("ConnectToTheNetwork"), L.Get("GetStarted")];
    private readonly List<(Ellipse Ground, TextBlock Number, FrameworkElement Check, TextBlock Name)> _rows = [];

    public GuideSteps()
    {
        var column = Build.Column(0);
        foreach (var (i, name) in Names.Index())
        {
            if (i > 0) column.Children.Add(new Border { Width = 1, Height = 16, Background = Theme.Rail.Brush, HorizontalAlignment = HorizontalAlignment.Left, Margin = new(12, 4, 0, 4) });
            var ground = new Ellipse { Width = 25, Height = 25 };
            var number = Build.Text($"{i + 1}", 12.5).Align(HorizontalAlignment.Center);
            // The circle does not grow with the text.
            number.IsTextScaleFactorEnabled = false;
            var check = Symbol.Check.View(11, Theme.AccentText).Align(HorizontalAlignment.Center);
            var label = Build.Text(name, 14);
            _rows.Add((ground, number, check, label));
            column.Children.Add(Build.Columns("25,*", 12, new Grid { Children = { ground, number, check } }, label));
        }
        Content = column;
        IsTabStop = false;
    }

    public void Show(FirstStep step, bool confirmed)
    {
        foreach (var (i, (ground, number, check, name)) in _rows.Index())
        {
            bool now = i == (int)step, done = i < (int)step || now && confirmed && step == FirstStep.Use;
            ground.Fill = (now ? Theme.Accent : Theme.T1.Fade(0.08, 0.12)).Brush;
            number.Visibility = done ? Visibility.Collapsed : Visibility.Visible;
            number.Foreground = (now ? Theme.OnAccent : Theme.T2).Brush;
            check.Visibility = done ? Visibility.Visible : Visibility.Collapsed;
            Symbols.Paint(check, now ? Theme.OnAccent : Theme.AccentText);
            name.FontWeight = now ? Build.Semibold : Microsoft.UI.Text.FontWeights.Normal;
            name.Foreground = (now ? Theme.T1 : Theme.T2).Brush;
            AutomationProperties.SetItemStatus(name, now ? L.Get("Current") : done ? L.Get("Completed") : "");
        }
    }
}

/// <summary>Where the configuration comes from.</summary>
public sealed partial class GuideImport : UserControl
{
    private readonly FirstRun _first;
    private readonly TextBox _input = new() { PlaceholderText = L.Get("SubscriptionURLNodeLinkOrConfigurationText"), AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, Height = 104, IsSpellCheckEnabled = false };
    private readonly Button _paste = new() { Content = L.Get("Paste") }, _pick = new() { Content = L.Get("ChooseFile") }, _next = new() { Content = L.Get("Continue"), Style = Build.Style("AccentButtonStyle"), MinWidth = 88 };
    private readonly ProgressRing _busy = new() { Width = 18, Height = 18, MinWidth = 0, MinHeight = 0 };
    private readonly StackPanel _others = Build.Column(4);
    private readonly TextBlock _empty = Build.Text(L.Get("NoUsableTextOnTheClipboard"), 12.5, Theme.Caption);
    private readonly TextBox _passphrase = new() { IsSpellCheckEnabled = false, FontFamily = ShareDialog.Code };
    private readonly Button _back = new() { Content = L.Get("Back"), MinWidth = 88 }, _open = new() { Content = L.Get("Open"), Style = Build.Style("AccentButtonStyle"), MinWidth = 88 };
    private readonly ProgressRing _opening = new() { Width = 18, Height = 18, MinWidth = 0, MinHeight = 0 };
    private readonly StackPanel _asking, _sealed;

    public GuideImport(AppContext app)
    {
        _first = app.First;
        _input.Named(L.Get("SubscriptionURLNodeLinkOrConfigurationText"));
        ScrollViewer.SetVerticalScrollBarVisibility(_input, ScrollBarVisibility.Auto);
        _input.TextChanged += (_, _) =>
        {
            _first.Text = _input.Text;
            _empty.Visibility = Visibility.Collapsed;
            // There is nothing to look over in what somebody shared: its passphrase is next.
            if (ShareText.Is(_input.Text)) Read(); else Ready();
        };
        _passphrase.Named(L.Get("Passphrase")).TextChanged += (_, _) => Ready();
        _passphrase.PreviewKeyDown += (_, e) =>
        {
            if (e.Key != VirtualKey.Enter || !_open.IsEnabled) return;
            e.Handled = true;
            _ = _first.Unseal(_passphrase.Text);
        };
        _open.Click += (_, _) => _ = _first.Unseal(_passphrase.Text);
        _back.Click += (_, _) =>
        {
            _first.Text = "";
            _first.Unasked();
        };
        // An address is one line, so the key that would begin the next goes on instead.
        _input.PreviewKeyDown += (_, e) =>
        {
            if (e.Key != VirtualKey.Enter || Composing.IsActive || !_next.IsEnabled || WebAddress.Complete(_input.Text) is null) return;
            e.Handled = true;
            Read();
        };
        _paste.Click += (_, _) => Paste();
        _pick.Click += (_, _) => Pick();
        _next.Click += (_, _) => Read();
        _empty.Visibility = Visibility.Collapsed;
        var buttons = Build.Columns("auto,auto,*,auto,auto", 8, _paste, _pick, _empty.Margin(6, 0, 0, 0), _busy, _next);
        _others.Children.Add(Way(Signs.Followed, Words.Text(TextTable.Message, "guide_follow"), null, new FirstSource.Follow()));
        if (_first.OwnConfig is { } path) _others.Children.Add(Way(Symbol.Folder, L.Get("ExistingConfiguration"), path, new FirstSource.Existing(path)));
        _others.Children.Add(Way(Signs.Config, L.Get("UseSample"), L.Get("DirectOnly"), new FirstSource.Example()));
        _asking = Build.Column(16, Build.Column(10, _input, buttons), _others, new NearbyNote(app.Nearby));
        _sealed = Build.Column(16, Build.Column(6, Build.Text(L.Get("Passphrase"), 12.5, Theme.Caption), _passphrase), Build.Columns("auto,*,auto,auto", 8, _back, new Border(), _opening, _open));
        Content = new Grid { Children = { _asking, _sealed } };
        IsTabStop = false;
    }

    private Border Way(Symbol symbol, string title, string? detail, FirstSource source) => Build.Card(GuideView.Line(symbol, title, detail, () => _ = _first.Read(source), 56), "Tile");

    private void Read() => _ = _first.Read(new FirstSource.Typed(_input.Text));

    private async void Paste()
    {
        try
        {
            var held = Clipboard.GetContent();
            string text = held.Contains(StandardDataFormats.Text) ? (await held.GetTextAsync()).Trim() : "";
            if (text.Length > 0) _input.Text = text;
            _empty.Visibility = text.Length > 0 ? Visibility.Collapsed : Visibility.Visible;
        }
        catch (System.Runtime.InteropServices.COMException)
        {
            // Another program has the clipboard open.
            _empty.Visibility = Visibility.Visible;
        }
    }

    private async void Pick()
    {
        var picker = new FileOpenPicker(XamlRoot.ContentIslandEnvironment.AppWindowId) { FileTypeFilter = { "*" } };
        if (await picker.PickSingleFileAsync() is { } picked) await _first.Read(new FirstSource.Picked(picked.Path));
    }

    public void Take() => (_first.Sealed is null ? _input : _passphrase).Focus(FocusState.Programmatic);

    private void Ready()
    {
        _next.IsEnabled = !_first.Busy && _input.Text.Trim().Length > 0;
        _open.IsEnabled = !_first.Busy && _passphrase.Text.Trim().Length > 0;
    }

    public void Show()
    {
        // A text box ends its lines its own way.
        if (_input.Text.ReplaceLineEndings("\n") != _first.Text.ReplaceLineEndings("\n")) _input.Text = _first.Text;
        _input.IsReadOnly = _passphrase.IsReadOnly = _busy.IsActive = _opening.IsActive = _first.Busy;
        bool closed = _first.Sealed is not null;
        if (closed != (_sealed.Visibility == Visibility.Visible) || _asking.Visibility == _sealed.Visibility)
        {
            (_asking.Visibility, _sealed.Visibility) = closed ? (Visibility.Collapsed, Visibility.Visible) : (Visibility.Visible, Visibility.Collapsed);
            _passphrase.Text = "";
            DispatcherQueue.TryEnqueue(Take);
        }
        _back.IsEnabled = !_first.Busy;
        _paste.IsEnabled = _pick.IsEnabled = !_first.Busy;
        foreach (var card in _others.Children.OfType<Border>()) ((Button)card.Child).IsEnabled = !_first.Busy;
        Ready();
    }
}

/// <summary>What was read, and what of the computer's traffic goes through it.</summary>
public sealed partial class GuideConnect : UserControl
{
    private readonly FirstRun _first;
    private readonly ServiceModel _service;
    private readonly Border _sign = new();
    private readonly TextBlock _name = Build.Text("", 14, null, Build.Semibold).Whole(), _holds = Build.Text("", 12.5, Theme.Caption).Whole();
    private readonly Expander _left = new() { HorizontalAlignment = HorizontalAlignment.Stretch, HorizontalContentAlignment = HorizontalAlignment.Stretch };
    private readonly List<CheckBox> _ways = [];
    private readonly Button _back = new() { Content = L.Get("Back"), MinWidth = 88 }, _go = new() { Style = Build.Style("AccentButtonStyle"), MinWidth = 116 };
    private readonly TextBlock _label = Build.Text("", 14, Theme.OnAccent);
    private readonly FrameworkElement _shield = Symbol.Administrator.View(14, Theme.OnAccent);
    private readonly ProgressRing _busy = new() { Width = 18, Height = 18, MinWidth = 0, MinHeight = 0 };
    private FirstProfile? _laid;
    private FirstSource? _source;

    public GuideConnect(AppContext app)
    {
        (_first, _service) = (app.First, app.Service);
        var words = Build.Column(2, _name, _holds);
        words.VerticalAlignment = VerticalAlignment.Center;
        var what = Build.Columns("26,*", 12, _sign, words);
        (what.Padding, what.MinHeight) = (new(14, 10, 14, 11), 58);
        var ways = Build.Column(0);
        // Both can be on, as in the toolbar's menu; with neither only the service runs.
        foreach (var (title, reach) in new[] { (Words.SystemProxy, "guide_reach_proxy"), (Words.Tun, "guide_reach_tun") })
        {
            if (ways.Children.Count > 0) ways.Children.Add(Build.Rule().Margin(42, 0, 0, 0));
            string far = Words.Text(TextTable.Message, reach);
            var way = new CheckBox
            {
                HorizontalAlignment = HorizontalAlignment.Stretch, HorizontalContentAlignment = HorizontalAlignment.Stretch, VerticalContentAlignment = VerticalAlignment.Center,
                Padding = new(8, 0, 14, 1), Margin = new(14, 7, 0, 7), MinHeight = 32, Content = Build.Columns("auto,*", 12, Build.Text(title, 14, null, Build.Medium), Build.Text(far, 12.5, Theme.Caption).Align(HorizontalAlignment.Right)),
            };
            way.Click += (_, _) => _first.Choose(_ways![0].IsChecked == true, _ways[1].IsChecked == true);
            _ways.Add(way.Named(L.F("CommaPair", title, far)));
            ways.Children.Add(way);
        }
        _back.Click += (_, _) => _first.Back();
        _go.Click += (_, _) => _ = _first.Connect();
        _go.Content = Build.Row(8, _shield, _label);
        Content = Build.Column(16, Build.Column(4, Build.Card(what), _left), Build.Card(ways));
        Actions = Build.Columns("auto,*,auto,auto", 12, _back, new Border(), _busy, _go).Margin(0, 16, 0, 0);
        IsTabStop = false;
    }

    /// <summary>The buttons under it.</summary>
    public FrameworkElement Actions { get; }

    public void Take() => _go.Focus(FocusState.Programmatic);

    private static Symbol Sign(FirstSource? source) => source switch { FirstSource.Follow => Signs.Followed, { Address: not null } => Signs.Subscription, _ => Signs.Config };

    public void Show()
    {
        if (!ReferenceEquals(_source, _first.Source) || !ReferenceEquals(_laid, _first.Found) || _sign.Child is null)
        {
            (_source, _laid) = (_first.Source, _first.Found);
            _sign.Child = Sign(_source).View(18, Theme.AccentText);
            _name.Text = _first.Name;
            _holds.Text = _first.Holds;
            _holds.Visibility = _holds.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
            var left = _first.Left;
            _left.Visibility = left.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
            _left.IsExpanded = false;
            _left.Header = Build.Text(L.F("Skipped", left.Count), 13, Theme.Caption);
            var list = Build.Column(8);
            foreach (var (item, why) in left) list.Children.Add(Build.Column(1, Build.Wrapping(item, 12.5), Build.Wrapping(why, 12, Theme.Caption)));
            _left.Content = new ScrollViewer { Content = list, MaxHeight = 160, Padding = new(0, 0, Build.Bar, 0) };
        }
        (_ways[0].IsChecked, _ways[1].IsChecked) = _first.Ways;
        foreach (var way in _ways) way.IsEnabled = !_first.Busy;
        var asks = _first.Asks;
        _shield.Visibility = asks is null || _first.Busy ? Visibility.Collapsed : Visibility.Visible;
        _label.Text = _first.Busy ? _service.Busy switch { ServiceVerb.Install => L.Get("Installing"), ServiceVerb.Start => L.Get("Starting"), _ => L.Get("Connecting") }
            : asks switch { ServiceVerb.Install => L.Get("InstallAndStart"), ServiceVerb.Start => L.Get("StartServiceDialog"), _ => _first.Ways == (false, false) ? L.Get("Continue") : L.Get("Connect") };
        _go.Named(_label.Text);
        _busy.IsActive = _first.Busy;
        _go.IsEnabled = _back.IsEnabled = !_first.Busy;
    }
}

/// <summary>What it is connected through, and what can come next.</summary>
public sealed partial class GuideUse : UserControl
{
    private readonly AppContext _app;
    private readonly FirstRun _first;
    private readonly KernelStore _store;
    private readonly ProgressRing _busy = new() { Width = 26, Height = 26, HorizontalAlignment = HorizontalAlignment.Left };
    private readonly StackPanel _facts = Build.Column(0);
    private readonly Border _connected;
    private readonly StackPanel _more;
    // Logged in, or what it waits for before the arrow.
    private readonly FrameworkElement _tailscaleOn = Symbol.Check.View(13, Theme.AccentText), _tailscaleOff;
    private readonly TextBlock _tailscaleState = Build.Text("", 12.5, Theme.Caption);
    private readonly Button _tailscale, _agents;
    private readonly FrameworkElement _agentsOn = Symbol.Check.View(13, Theme.AccentText), _agentsOff = Symbol.Right.View(10, Theme.T3);
    private readonly Button _back = new() { Content = L.Get("Back"), MinWidth = 88 }, _again = new() { Content = Words.Button(ConclusionButton.RetryManaged), MinWidth = 88 }, _home = new() { Content = L.Get("GoToHome"), Style = Build.Style("AccentButtonStyle"), MinWidth = 116 };

    public GuideUse(AppContext app)
    {
        (_app, _first, _store) = (app, app.First, app.Store);
        _connected = Build.Card(_facts);
        _tailscaleOff = Build.Row(8, _tailscaleState, Symbol.Right.View(10, Theme.T3));
        _tailscale = GuideView.Line(Signs.Tailscale, "Tailscale", null, async () =>
        {
            if (Tailnet?.State != TailscaleState.Running) await TailscaleDialog.Show(this, app.Endpoints, Tailscale);
        }, 46, new Grid { Children = { _tailscaleOn, _tailscaleOff } });
        _agents = GuideView.Line(Symbol.Terminal, CommandIntro.Agents, null, async () =>
        {
            await CommandIntro.Show(this, app.Command);
            Show();
        }, 46, new Grid { Children = { _agentsOn, _agentsOff } });
        var next = Build.Column(0,
            GuideView.Line(Signs.Phone, Words.Text(TextTable.Message, "guide_phone"), null, () => PairingDialog.Show(this, _store), 46), Build.Rule().Margin(52, 0, 0, 0),
            _tailscale, Build.Rule().Margin(52, 0, 0, 0),
            _agents);
        _more = Build.Column(8, Build.Text(Words.Text(TextTable.Message, "guide_more"), 14, null, Build.Semibold), Build.Card(next));
        _back.Click += (_, _) => _first.Back();
        _again.Click += (_, _) => _ = _first.Confirmed ? _first.Test() : _first.Connect();
        _home.Click += (_, _) => Leave(_ => app.Go(PageKind.Home, null));
        Content = Build.Column(20, _busy, _connected, _more);
        Actions = Build.Columns("auto,auto,*,auto", 8, _back, _again, new Border(), _home).Margin(0, 20, 0, 0);
        IsTabStop = false;
    }

    /// <summary>Ends the guide and goes on in the window under it.</summary>
    private void Leave(Action<FrameworkElement> on)
    {
        var root = (FrameworkElement)XamlRoot.Content;
        _first.Finish();
        on(root);
    }

    /// <summary>The Tailscale endpoint there is already.</summary>
    private string? Tailscale => _app.Endpoints.All.FirstOrDefault(e => e.Type == EndpointKind.Tailscale)?.Name;
    private TailscaleStatus? Tailnet => Tailscale is { } name ? _app.Endpoints.Tailnet(name) : null;

    /// <summary>The buttons under it.</summary>
    public FrameworkElement Actions { get; }

    public void Take() => _home.Focus(FocusState.Programmatic);

    private static Grid Fact(string name, string value, FrameworkElement? end = null)
    {
        var row = Build.Columns("auto,*,auto", 12, Build.Text(name, 13.5, Theme.Caption), Build.Text(value, 13.5).Whole().Align(HorizontalAlignment.Right), end ?? new Border());
        (row.MinHeight, row.Padding) = (42, new(14, 0, 14, 0));
        return row;
    }

    public void Show()
    {
        static Visibility On(bool on) => on ? Visibility.Visible : Visibility.Collapsed;
        bool confirmed = _first.Confirmed, busy = !confirmed && (_first.Busy || _store.CaptureBusy), dead = _first.IsDead;
        _busy.IsActive = busy;
        _busy.Visibility = On(busy);
        _connected.Visibility = _more.Visibility = On(confirmed);
        _back.Visibility = _again.Visibility = On(!busy && (!confirmed || dead));
        if (!confirmed) return;
        bool joined = Tailnet?.State == TailscaleState.Running;
        (_tailscaleOn.Visibility, _tailscaleOff.Visibility) = (On(joined), On(!joined));
        _tailscaleState.Text = Tailnet is { } tailnet ? TailnetText.State(tailnet.State) : "";
        _tailscale.IsTabStop = _tailscale.IsHitTestVisible = !joined;
        _tailscale.Named(Words.Join("Tailscale", joined ? TailnetText.State(TailscaleState.Running) : _tailscaleState.Text));
        bool command = _app.Command.On;
        (_agentsOn.Visibility, _agentsOff.Visibility) = (On(command), On(!command));
        _agents.IsTabStop = _agents.IsHitTestVisible = !command;
        _facts.Children.Clear();
        _facts.Children.Add(Fact(L.Get("TrafficCapture"), _store.Capture is { } capture && CaptureLook.Label(capture.Actual) is { } label ? label : "—"));
        foreach (var (group, node) in _first.InUse)
        {
            var latency = new LatencyLabel();
            bool any = _store.Summary.Find(node)?.Role != Role.Block;
            latency.Show(any ? _store.Latency(node) : null, _store.IsTesting(node), any);
            _facts.Children.Add(Build.Rule().Margin(14, 0, 0, 0));
            _facts.Children.Add(Fact(Nodes.GroupLabel(group), _store.Summary.Label(node), latency));
        }
    }
}
