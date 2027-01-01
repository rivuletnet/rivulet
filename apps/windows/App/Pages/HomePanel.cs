using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Rivulet.App;

/// <summary>One of the two cards: the nodes in use or the busiest services, a reading each.</summary>
public sealed partial class HomePanel : Grid
{
    private readonly AppContext _app;
    private readonly HomeModel _model;
    private readonly bool _services;
    private readonly Grid _heading;
    private readonly TextBlock _name, _count, _metric, _empty;
    private readonly Button _import;
    private readonly StackPanel _rows = new();
    private readonly StackPanel _body;
    private readonly List<HomeRow> _made = [];
    private HomeLayout _layout;

    public HomePanel(AppContext app, HomeModel model, bool services)
    {
        (_app, _model, _services) = (app, model, services);
        _name = Build.Text("", 14.5, null, Build.Semibold);
        _count = Build.Text("", 12, Theme.Caption);
        // Of the nodes the card has only those in use: a number would read as all there are.
        _count.Visibility = services ? Visibility.Visible : Visibility.Collapsed;
        _metric = Build.Text("", 11.5, Theme.Caption);
        _empty = Build.Text(L.Get("NoDataYet"), 13, Theme.Caption);
        _import = new Button { Content = L.Get("ImportConfiguration"), Style = Build.Style("AccentButtonStyle"), Margin = new(0, 6, 0, 0) };
        _import.Click += (_, _) =>
        {
            if (app.First.Fresh) app.First.Resume(); else app.Go(PageKind.Config, ConfigPage.ImportTarget);
        };
        var icon = (services ? Signs.Site : Signs.Node).View(services ? 16 : 19, Theme.Caption).Sized(19, 19);
        var open = Build.Quiet(Build.Row(7, icon, _name, _count, Symbol.Right.View(8, Theme.Faint)), () => _app.Go(services ? PageKind.Insight : PageKind.Nodes, services ? InsightView.Discoveries : null));
        open.Height = 28;
        _heading = Build.Columns("auto,*", 8, open, _metric.Align(HorizontalAlignment.Right));
        _body = Build.Column(0, _heading, _rows);
        Children.Add(Build.Card(_body));
    }

    public void Arrange(HomeLayout layout)
    {
        _layout = layout;
        Height = layout.PanelHeight;
        _body.Margin = new(layout.ContentInset, 0, layout.ContentInset, 0);
        _heading.Height = layout.Heading;
        _name.FontSize = layout.Heading < 40 ? 13.5 : 14.5;
        _empty.Height = 20;
        _empty.Margin = new(0, (layout.Row - 20) / 2, 0, 0);
    }

    public void Update(HomeReadings readings)
    {
        if (!_services && _app.Store.IsBlank)
        {
            _name.Text = Pages.Title(PageKind.Nodes);
            _count.Text = _metric.Text = "";
            _import.Content = _app.First.Fresh ? L.Get("ContinueSetup") : L.Get("ImportConfiguration");
            Fill([_import]);
            return;
        }
        if (!_services && readings.Direct)
        {
            Direct(readings.Network);
            return;
        }
        var entries = _services ? readings.Services : readings.Nodes;
        _name.Text = _services ? L.Get("FrequentServices") : readings.Global ? L.Get("GlobalNode") : Pages.Title(PageKind.Nodes);
        _count.Text = readings.ServiceCount > 0 ? readings.ServiceCount.ToString() : "";
        _metric.Text = entries.Count == 0 ? "" : _services ? L.Get("TimeToFirstByte") : L.Get("RoundTripTime");
        while (_made.Count < entries.Count) _made.Add(new(_app, _model, _services));
        int shown = Math.Min(entries.Count, _layout.RowLimit);
        for (int i = 0; i < shown; i++) _made[i].Show(entries[i], _layout, readings.Limit);
        Fill(shown == 0 ? [_empty] : [.. _made.Take(shown)]);
    }

    private void Direct(HomeNetwork network)
    {
        _name.Text = Words.Direct;
        _count.Text = _metric.Text = "";
        List<(string, string)> facts = [(L.Get("DirectLatency"), network.Direct is { } d ? Format.Ms(d.Median) : "—")];
        if (network.Direct?.Reference is { } usual) facts.Add((L.Get("Typical"), Format.Ms(usual)));
        if (network.Share is { } share) facts.Add((L.Get("DirectTrafficShare"), Format.Percent(share)));
        facts.Add((L.Get("ConnectionHistory"), $"TCP {network.TcpFlows}   UDP {network.UdpFlows}"));
        _rows.Children.Clear();
        foreach (var (name, value) in facts) _rows.Children.Add(Build.Fact(name, value).Sized(height: _layout.Row));
    }

    private void Fill(FrameworkElement[] rows)
    {
        if (_rows.Children.SequenceEqual(rows)) return;
        _rows.Children.Clear();
        foreach (var row in rows) _rows.Children.Add(row);
    }
}

public sealed partial class HomeRow : Grid
{
    private readonly HomeModel _model;
    private readonly AppContext _app;
    private readonly Button _button;
    private readonly SiteIcon? _icon;
    private readonly TextBlock _title, _subtitle, _tested, _figure, _usual;
    private readonly FrameworkElement _flag;
    private readonly Meter _meter = new(56);
    private readonly Grid _columns;
    private HomeEntry? _entry;

    public HomeRow(AppContext app, HomeModel model, bool service)
    {
        (_app, _model) = (app, model);
        _title = Build.Text("", 13.5);
        _subtitle = Build.Text("", 11.5, Theme.Caption);
        _figure = Build.Text("", 13.5, null, Build.Medium);
        _tested = Build.Text(Words.Test, 11, Theme.Caption);
        _tested.VerticalAlignment = VerticalAlignment.Center;
        var figure = Build.Row(4, _tested, _figure);
        figure.HorizontalAlignment = HorizontalAlignment.Right;
        _usual = Build.Text("", 11, Theme.Caption);
        _usual.HorizontalAlignment = HorizontalAlignment.Right;
        _flag = Symbol.WarningFilled.View(11, Theme.Reject);
        var name = Build.Column(1, Build.Columns("auto,auto", 5, _title, _flag), _subtitle);
        var reading = Build.Column(1, figure, _usual);
        name.VerticalAlignment = reading.VerticalAlignment = VerticalAlignment.Center;
        _columns = service ? Build.Columns("auto,*,auto,auto", 10, _icon = new(app.Icons), name, reading, _meter) : Build.Columns("*,auto,auto", 10, name, reading, _meter);
        _button = Build.Quiet(_columns, Details);
        _button.VerticalContentAlignment = VerticalAlignment.Stretch;
        _button.Margin = new(-6, 1.5, -6, 1.5);
        Children.Add(_button);
    }

    public void Show(HomeEntry entry, HomeLayout layout, double limit)
    {
        _entry = entry;
        Height = layout.Row;
        _columns.ColumnSpacing = layout.Narrow ? 7 : 10;
        _meter.Width = layout.Narrow ? 38 : 56;
        _icon?.Show(entry.Title, entry.Service?.Domain);
        _title.Text = entry.Title;
        _title.FontSize = layout.Row < 45 ? 12.5 : 13.5;
        _subtitle.Text = entry.Subtitle;
        _subtitle.FontSize = layout.Row < 45 ? 11 : 11.5;
        _subtitle.Visibility = entry.Subtitle.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        _flag.Visibility = entry.FlagObject ? Visibility.Visible : Visibility.Collapsed;
        bool worse = entry.HighlightReading;
        _figure.Foreground = (worse ? Theme.Warning : entry.Bar is null ? Theme.Caption : Theme.T1).Brush;
        _tested.Visibility = entry.Tested ? Visibility.Visible : Visibility.Collapsed;
        Build.Figure(_figure, Reading, 11, worse ? Theme.Warning : Theme.Caption);
        _usual.Text = worse ? entry.Comparison ?? "" : "";
        _usual.Visibility = _usual.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        _meter.Show(entry.Bar, limit, worse ? Theme.Reject : Theme.LegNode);
        AutomationProperties.SetName(_button, string.Join(L.Get("Comma"), new[] { entry.Title, entry.Subtitle, $"{entry.Metric} {Reading}", entry.Comparison }.Where(s => !string.IsNullOrEmpty(s))));
    }

    private string Reading => _entry?.Measure is { } m ? Format.Ms(m.Median) : "—";

    private void Details()
    {
        if (_entry is not { } entry) return;
        var details = Build.Column(9);
        var flyout = Build.Flyout(324, details, entry.Service is null ? Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.Right : Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.Left);
        void Fact(string name, string value) => details.Children.Add(Build.Fact(name, value));
        var title = Build.Wrapping(entry.Title, 14);
        title.FontWeight = Build.Semibold;
        title.IsTextSelectionEnabled = true;
        string under = Words.Join(entry.Service is { SiteName: not null } site ? site.Domain : null, entry.Subtitle.Length > 0 ? entry.Subtitle : null);
        details.Children.Add(under.Length > 0 ? Build.Column(3, title, Build.Wrapping(under, 12.5, Theme.Caption)) : title);
        details.Children.Add(Build.Rule());
        Fact(entry.Metric, Reading);
        if (entry.Measure?.Reference is { } usual) Fact(L.Get("Typical"), Format.Ms(usual));
        string origin = Words.Join([
            entry.Source switch { RttSource.Session => L.Get("ReusedSessions"), RttSource.Connect => L.Get("NewConnections"), _ => null },
            entry.Measure?.Samples is { } n ? L.Count("Sample", n) : null]);
        if (origin.Length > 0) details.Children.Add(Build.Wrapping(origin, 12, Theme.Caption));
        if (entry.Service is { } service)
        {
            foreach (var (stage, measure) in service.Stages)
                if (stage != Rivulet.Control.InsightStage.FirstDownload) Fact(Words.Stage(stage), Format.Ms(measure.Median));
            Fact(L.Get("ConnectionsClosedInTheLastMinutes"), service.Flows.ToString());
        }
        else if (entry is { Routes: { Count: > 0 } routes, Tested: false })
        {
            bool grouped = routes.Any(r => r.Group is not null);
            details.Children.Add(Build.Rule());
            Fact(grouped ? L.Get("TrafficShareByGroupInTheLast") : L.Get("TrafficShareInTheLastMinutes"), Format.Percent(routes.Sum(r => r.Share)));
            Fact(grouped ? L.Get("ConnectionsByGroup") : L.Get("ConnectionHistory"), $"TCP {routes.Sum(r => (long)r.TcpFlows)}   UDP {routes.Sum(r => (long)r.UdpFlows)}");
        }
        foreach (var note in entry.ExtraNotes)
            details.Children.Add(Build.Wrapping(note.Line, 12.5, note.Tone == HomeTone.Orange ? Theme.Warning : Theme.Caption));
        if (entry.Service is null)
        {
            details.Children.Add(Build.Rule());
            details.Children.Add(Build.Link(L.Get("ViewInNodes"), () =>
            {
                flyout.Hide();
                _app.Go(PageKind.Nodes, entry.Name);
            }));
        }
        flyout.ShowAt(_button);
    }
}
