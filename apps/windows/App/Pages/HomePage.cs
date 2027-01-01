using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Rivulet.App;

/// <summary>
/// The Mac's overview: traffic, the totals, the nodes and the services in two cards, and the
/// network along the bottom.
/// </summary>
public sealed partial class HomePage : Page
{
    private readonly HomeModel _model;
    private readonly TrafficReadouts _traffic;
    private readonly HomeTotals _totals;
    private readonly HomePanel _nodes, _services;
    private readonly HomeFooter _footer;
    private readonly ScrollViewer _scroll;
    private readonly StackPanel _content;
    private readonly Grid _panels = new();
    private readonly Grid _figures;
    private HomeLayout _layout;
    private readonly Arrival _arrival;
    private readonly Ticker _late, _patience;
    private readonly ProgressRing _reading = new() { Width = 22, Height = 22, Visibility = Visibility.Collapsed, IsHitTestVisible = false };
    private bool _watching, _open, _waiting = true;

    public HomePage(AppContext app) : base(app)
    {
        _model = new(app.Store);
        _traffic = new(_model, app.Preferences);
        _totals = new(app, _model, () => _traffic.Range = TrafficRange.Day);
        _nodes = new(app, _model, services: false);
        _services = new(app, _model, services: true);
        _footer = new(app, _model);
        _model.Changed += Fill;
        _model.Reported += app.Activity.Report;
        _model.TrafficChanged += Tick;
        _figures = Build.Rows("auto,auto", 0, _traffic, _totals);
        _panels.ColumnDefinitions.Add(new());
        _panels.ColumnDefinitions.Add(new());
        _panels.Children.Add(_nodes.At(column: 0));
        _panels.Children.Add(_services.At(column: 1));
        _content = Build.Column(0, _figures, _panels);
        _content.MaxWidth = HomeLayout.MaxWidth;
        // A scroll view centres content narrower than itself twice over: the grid takes its width.
        _scroll = new() { Content = new Grid { Children = { _content } }, VerticalScrollBarVisibility = ScrollBarVisibility.Auto, HorizontalScrollMode = ScrollMode.Disabled };
        RowDefinitions.Add(new());
        RowDefinitions.Add(new() { Height = GridLength.Auto });
        Children.Add(_scroll.At(row: 0));
        Children.Add(_footer.At(row: 1));
        _panels.PointerEntered += (_, _) =>
        {
            var shown = _model.Readings(_layout.RowLimit);
            _model.Held = [.. shown.Nodes.Concat(shown.Services).Select(e => e.Id)];
        };
        _panels.PointerExited += (_, _) => _model.Held = [];
        SizeChanged += (_, e) => Arrange(new(e.NewSize.Width, e.NewSize.Height));
        this.Painted(Fill);
        _arrival = new(_traffic, _totals, _panels, _footer);
        Children.Add(_reading.Named(L.Get("Loading")));
        _late = new(TimeSpan.FromMilliseconds(500), () =>
        {
            _reading.IsActive = true;
            _reading.Visibility = Visibility.Visible;
            Motion.Fade(_reading, 1, 0.2, from: 0);
        }, once: true);
        _patience = new(TimeSpan.FromSeconds(2), () => Arrive(true), once: true);
        Loaded += (_, _) => Arrive();
        Unloaded += (_, _) => _arrival.Settle();
    }

    /// <summary>The window went: opened again, the page arrives again.</summary>
    public void Renew() => _waiting = true;

    private void Arrive(bool timedOut = false)
    {
        if (!_waiting || !_open || !IsLoaded || _layout.RowLimit == 0 || Store.State != RunState.Running) return;
        if (!timedOut && (!_model.Ready || _model.Reading)) return;
        _waiting = false;
        _late.Stop();
        _patience.Stop();
        if (_reading.IsActive) Motion.Fade(_reading, 0, 0.12, HideReading);
        _arrival.Play();
    }

    private void HideReading()
    {
        _reading.IsActive = false;
        _reading.Visibility = Visibility.Collapsed;
    }

    protected override void Open(object? target)
    {
        _watching = true;
        Store.Changed += Watch;
        App.First.Changed += Watch;
        Watch();
    }

    protected override void Close()
    {
        _watching = false;
        Store.Changed -= Watch;
        App.First.Changed -= Watch;
        Rest();
    }

    /// <summary>While the guide or the stopped message is in its place, the page needs no traffic or insight.</summary>
    private void Watch()
    {
        // An earlier listener to the same change may already have left this page.
        if (!_watching) return;
        if (Store.State != RunState.Running || App.First.Covers)
        {
            Rest();
            Renew();
            return;
        }
        if (_open)
        {
            Fill();
            return;
        }
        _open = true;
        if (_waiting)
        {
            _arrival.Wait();
            _late.Start();
            _patience.Start();
        }
        // Left by a click on a row, the page is not told that the pointer went.
        _model.Held = [];
        Store.LatencyChanged += Fill;
        _model.Open();
        Fill();
    }

    private void Rest()
    {
        if (!_open) return;
        _open = false;
        _late.Stop();
        _patience.Stop();
        HideReading();
        Store.LatencyChanged -= Fill;
        _model.Dispose();
    }

    private void Arrange(HomeLayout layout)
    {
        _layout = layout;
        _figures.Margin = new(layout.Inset, 0, layout.Inset, 0);
        _figures.RowDefinitions[1].Height = new(layout.Summary);
        _traffic.Margin = new(0, layout.Top, 0, 0);
        _traffic.Arrange(layout);
        _totals.ColumnSpacing = layout.Columns;
        _panels.ColumnSpacing = layout.Gap;
        _panels.Margin = new(layout.PanelInset, layout.Padding, layout.PanelInset, layout.Gap);
        _footer.Margin = new(layout.PanelInset, 0, layout.PanelInset, layout.Padding);
        _footer.MaxWidth = HomeLayout.MaxWidth - 2 * layout.PanelInset;
        _nodes.Arrange(layout);
        _services.Arrange(layout);
        _footer.Arrange(layout);
        Fill();
    }

    private void Tick()
    {
        _traffic.Update();
        _totals.UpdateTraffic();
    }

    private void Fill()
    {
        if (!_open || _layout.RowLimit == 0) return;
        var readings = _model.Readings(_layout.RowLimit);
        _nodes.Update(readings);
        _services.Update(readings);
        _footer.Update(readings);
        _totals.UpdateFlows();
        Arrive();
    }
}

/// <summary>Download and upload now, the chart below them and the period on the right.</summary>
public sealed partial class TrafficReadouts : Grid
{
    private const double ReadingsHeight = 56;

    private sealed class Readout
    {
        private readonly bool _upload;
        private readonly TextBlock _label, _number, _peak;
        public readonly Grid View;

        public Readout(bool upload)
        {
            _upload = upload;
            var tint = upload ? Theme.UpText : Theme.DownText;
            var arrow = (upload ? Symbol.Up : Symbol.Down).View(11, tint);
            _label = Build.Text("", 12.5, tint, Build.Medium);
            _peak = Build.Text("", 11.5, Theme.Caption);
            _number = Build.Text("", 29, null, Build.Medium);
            var head = Build.Row(6, arrow, _label, _peak.Margin(6, 0, 0, 0));
            head.VerticalAlignment = VerticalAlignment.Top;
            _number.VerticalAlignment = VerticalAlignment.Top;
            _number.Margin = new(0, 15, 0, 0);
            View = new() { Height = ReadingsHeight, Children = { head, _number } };
        }

        public void Arrange(double width) => _number.FontSize = width < 274 ? 27 : 29;

        public void Show(double? rate, bool average, string? peak)
        {
            string direction = _upload ? Words.Upload : Words.Download;
            _label.Text = average ? L.F("AverageRate", direction) : _upload ? L.Get("Upload") : L.Get("Download");
            _peak.Text = peak ?? "";
            Build.Figure(_number, rate is { } r ? Format.Rate(r) : "—", 12, gap: "  ");
        }
    }

    private readonly HomeModel _model;
    private readonly Preferences _preferences;
    private readonly Readout _down = new(false), _up = new(true);
    private readonly Grid _readings;
    private readonly TrafficChartView _chart;
    private Segments<TrafficRange>? _period;
    private bool _peaks, _keepPeaks;
    private TrafficRange _range;

    public TrafficReadouts(HomeModel model, Preferences preferences)
    {
        (_model, _preferences) = (model, preferences);
        _range = preferences.Range;
        _chart = new(model) { Margin = new(0, 9, 0, 0) };
        _chart.Inspecting += Show;
        _readings = Build.Columns("*,*", 0, _down.View, _up.View);
        _readings.Background = Theme.T1.Fade(0).Brush;
        _readings.PointerEntered += (_, _) => Peaks(true);
        _readings.PointerExited += (_, _) => Peaks(false);
        _readings.PointerPressed += (_, _) =>
        {
            _keepPeaks = !_keepPeaks;
            Show();
        };
        RowDefinitions.Add(new() { Height = new(ReadingsHeight) });
        RowDefinitions.Add(new());
        Children.Add(_readings);
        Children.Add(_chart.At(row: 1));
    }

    public TrafficRange Range
    {
        get => _range;
        set
        {
            _range = value;
            _preferences.Range = value;
            if (_period is not null) _period.Value = value;
            Update();
        }
    }

    public void Arrange(HomeLayout layout)
    {
        Height = HomeLayout.ReadoutHeight + layout.Chart;
        _readings.ColumnSpacing = layout.Columns;
        double width = (Math.Min(ActualWidth > 0 ? ActualWidth : 800, HomeLayout.MaxWidth) - layout.Columns) / 2;
        _down.Arrange(width);
        _up.Arrange(width);
        if (_period is not null) return;
        _period = new(L.Get("TrafficPeriod"), Enum.GetValues<TrafficRange>().Select(r => (r, r.Label())), _range);
        _period.Align(HorizontalAlignment.Right, VerticalAlignment.Top).Margin(0, -10, -12, 0);
        _period.Picked += r => Range = r;
        Children.Add(_period);
    }

    private void Peaks(bool on)
    {
        _peaks = on;
        Show();
    }

    public void Update()
    {
        _chart.Update(_range);
        Show();
    }

    private void Show()
    {
        var seen = _chart.Inspected;
        var now = seen ?? _model.Current;
        bool average = seen is not null && _range != TrafficRange.Minute;
        var minute = seen is { } s && _range == TrafficRange.Hour ? _model.Minute(s.T) : null;
        bool peaks = _peaks || _keepPeaks || seen is not null;
        var (down, up) = peaks && minute is null ? _model.Peak(_range) : default;
        string Peak(double all, ulong? own) => minute is null ? L.Get("Peak") + Format.Rate(all) : L.Get("PeakThisMinute") + (own is { } o ? Format.Rate(o) : "—");
        _down.Show(now?.Down, average, peaks ? Peak(down, minute?.PeakDownloadRate) : null);
        _up.Show(now?.Up, average, peaks ? Peak(up, minute?.PeakUploadRate) : null);
    }
}

/// <summary>Today's bytes and the flows running now, each opening what it sums up.</summary>
public sealed partial class HomeTotals : Grid
{
    private sealed class Total
    {
        private readonly TextBlock _value = Build.Text("—", 14, null, Build.Medium), _detail = Build.Text("", 11.5, Theme.Caption).Whole();
        private readonly string _title;
        public readonly Button Button;

        public Total(Symbol symbol, string title)
        {
            _title = title;
            var left = Build.Row(6, symbol.View(13, Theme.Caption).Sized(16), Build.Text(title, 12.5, Theme.T1.Fade(0.73)),
                _value.Margin(4, 0, 0, 0), Symbol.Right.View(8, Theme.Caption));
            _detail.HorizontalAlignment = HorizontalAlignment.Right;
            Button = Build.Quiet(Build.Columns("auto,*", 8, left, _detail));
            Button.Height = 30;
        }

        public void Show(string value, string detail)
        {
            Build.Figure(_value, value, 12);
            _detail.Text = detail;
            AutomationProperties.SetName(Button, L.F("MetricWithDetail", _title, value, detail));
        }
    }

    private readonly HomeModel _model;
    private readonly Total _today = new(Symbol.Share, L.Get("TrafficToday")), _flows = new(Symbol.Link, L.Get("ActiveConnections"));

    public HomeTotals(AppContext app, HomeModel model, Action showDay)
    {
        _model = model;
        ColumnDefinitions.Add(new());
        ColumnDefinitions.Add(new());
        Children.Add(_today.Button);
        Children.Add(_flows.Button.At(column: 1));
        _flows.Button.Click += (_, _) => app.Go(PageKind.Insight, InsightModel.ActiveTarget);
        _today.Button.Click += (_, _) =>
        {
            var details = Build.Column(9);
            var flyout = Build.Flyout(254, details);
            var (down, up) = _model.Today;
            var classes = _model.TodayClasses;
            details.Children.Add(Build.Text(L.Get("TrafficToday"), 14, null, Build.Semibold));
            details.Children.Add(Build.Fact(L.Get("Download"), Format.Bytes(down)));
            details.Children.Add(Build.Fact(L.Get("Upload"), Format.Bytes(up)));
            if (classes.Total > 0) details.Children.Add(Build.Rule());
            void Share(string name, ulong bytes, bool always = false)
            {
                if (bytes > 0 || always) details.Children.Add(Build.Fact(name, $"{Format.Bytes(bytes)}   {Format.Percent(bytes / (double)classes.Total)}"));
            }
            if (classes.Total > classes.Unknown)
            {
                Share(L.Get("Proxy"), classes.Proxy, true);
                Share(Words.Direct, classes.Direct, true);
                Share(L.Get("Mesh"), classes.Mesh);
            }
            Share(L.Get("Unclassified"), classes.Unknown);
            details.Children.Add(Build.Rule());
            details.Children.Add(Build.Link(L.Get("ViewTrafficForTheWholeDay"), () =>
            {
                flyout.Hide();
                showDay();
            }));
            flyout.ShowAt(_today.Button);
        };
    }

    public void UpdateTraffic()
    {
        var (down, up) = _model.Today;
        _today.Show(Format.Bytes(down + up), $"↓ {Format.Bytes(down)}   ↑ {Format.Bytes(up)}");
    }

    public void UpdateFlows() => _flows.Show(_model.Active is { } active ? Format.Count(active) : "—", _model.ActiveCaption);
}
