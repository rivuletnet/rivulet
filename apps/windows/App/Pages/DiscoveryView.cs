using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>The traffic over time on top. Below it what moved the most, or the chosen problem.</summary>
public sealed partial class DiscoveryView : Grid
{
    private readonly AppContext _app;
    private readonly InsightModel _insight;
    private readonly DiscoveryModel _model;
    private readonly BigBytes _down = new(false), _up = new(true);
    private readonly DayChart _chart;
    private readonly TextBlock _empty = Build.Text(L.Get("NoRecords"), 13, Theme.Caption).Align(HorizontalAlignment.Center);
    private readonly ProgressRing _reading = Build.Reading(24);
    private readonly Movers _movers;
    private readonly Grid _below = new();
    private ProblemPanel? _problem;

    public DiscoveryView(AppContext app, InsightModel model)
    {
        (_app, _insight, _model) = (app, model, model.Discovery);
        _chart = new(app, model);
        _movers = new(app, model);
        var plot = new Grid { Children = { _chart, _reading, _empty } };
        var all = Build.Rows("auto,auto,*", 14, Build.Row(36, _down, _up).Margin(4, 0, 4, 0), plot.Margin(4, 0, 4, 0), _below);
        Children.Add(all.Margin(20, 14, 20, 20));
        SizeChanged += (_, e) => plot.Height = Math.Clamp(Math.Round(e.NewSize.Height * 0.24), 96, 230) + 20;
    }

    private void Below(FrameworkElement shown)
    {
        if (_below.Children.Count == 1 && _below.Children[0] == shown) return;
        _below.Children.Clear();
        _below.Children.Add(shown);
    }

    public void Fill()
    {
        var (selected, overview) = (_model.Selected, _model.Overview);
        _down.Show(selected?.DownloadedBytes ?? overview?.DownloadedBytes);
        _up.Show(selected?.UploadedBytes ?? overview?.UploadedBytes);
        _chart.Fill();
        bool none = overview is { Bars.Count: 0 } || overview is null && _model.Unavailable;
        _empty.Visibility = none ? Visibility.Visible : Visibility.Collapsed;
        _reading.IsActive = overview is null && !_model.Unavailable && _app.Store.Status.IsOpen;
        if (selected is null)
        {
            _problem = null;
            Below(_movers);
            _movers.Fill();
            return;
        }
        if (_problem?.Id != selected.Id) _problem = new(_app, _insight, selected.Id);
        Below(_problem);
        _problem.Show(selected);
    }

    private sealed partial class BigBytes : StackPanel
    {
        private readonly TextBlock _figure = Build.Text("", 28, null, Build.Medium);

        public BigBytes(bool up)
        {
            var tint = up ? Theme.UpText : Theme.DownText;
            Children.Add(Build.Row(5, (up ? Symbol.Up : Symbol.Down).View(12, tint), Build.Text(up ? Words.Upload : Words.Download, 12.5, tint, Build.Medium)));
            Children.Add(_figure);
        }

        public void Show(ulong? bytes) => Build.Figure(_figure, bytes is { } b ? Format.Bytes(b) : "—", 13);
    }
}

/// <summary>The apps and the sites that moved the most.</summary>
public sealed partial class Movers : Grid
{
    private readonly AppContext _app;
    private readonly InsightModel _model;
    private readonly Table[] _tables;

    public Movers(AppContext app, InsightModel model)
    {
        (_app, _model) = (app, model);
        _tables = [new(this, L.Get("TopAppsByTraffic")), new(this, L.Get("TopSitesByTraffic"))];
        Children.Add(Build.Columns("*,*", 12, _tables));
    }

    public void Fill()
    {
        var report = _model.Discovery;
        if (report.Overview is null) return;
        // No app is marked: what cannot be reached is a site or an outbound it uses.
        var apps = report.Apps.Select(a => new LinkLine(LinkPoint.Of(new FlowOrigin { Key = a.Key, Kind = a.Kind, Name = a.Name }))
        {
            Bytes = (a.DownloadedBytes, a.UploadedBytes), Program = _model.Connections.Program(new(FlowAxis.Source, a.Key, a.Kind)),
        }).ToList();
        var troubles = report.Troubles;
        var sites = report.Sites.OrderByDescending(s => s.DownloadedBytes + s.UploadedBytes).Select(s => new LinkLine(LinkPoint.Of(s.Site)) { Bytes = (s.DownloadedBytes, s.UploadedBytes), Condition = troubles.At(LinkKey.Site(s.Site.Key))?.Condition ?? InsightCondition.Fine }).ToList();
        double most = Math.Max(1, apps.Concat(sites).Select(l => (double)(l.Bytes!.Value.Down + l.Bytes.Value.Up)).DefaultIfEmpty().Max());
        string query = report.Search.Trim();
        foreach (var (table, lines) in _tables.Zip([apps, sites]))
            table.Show([.. lines.Where(l => l.Point.Title.Contains(query, StringComparison.OrdinalIgnoreCase)).Select(l => l with { Limit = most, Value = Format.Bytes(l.Bytes!.Value.Down + l.Bytes.Value.Up) })], query.Length > 0);
    }

    private sealed partial class Table : Grid
    {
        private readonly TextBlock _empty = Build.Text("", 13, Theme.Caption).Align(HorizontalAlignment.Center);
        private readonly Grid _holder = new();
        private IReadOnlyList<LinkLine> _lines = [];
        private Rows<LinkLine>? _rows;
        private double _meter = -1;

        public Table(Movers of, string title)
        {
            Children.Add(Build.Card(Build.Rows("auto,*", 0, Build.Text(title, 14, null, Build.Semibold).Margin(16, 13, 16, 8), new Grid { Children = { _holder, _empty } })));
            SizeChanged += (_, e) =>
            {
                double width = e.NewSize.Width, meter = width > 430 ? Math.Round(Math.Min(170, width * 0.26) / 10) * 10 : width > 320 ? 60 : 0;
                if (meter == _meter) return;
                _meter = meter;
                _rows = new(() => new LinkRow(of._app, new(40, 26, 64, meter, meter == 0, Build.Bar), true), l => $"{l.Point.Key.Kind}:{l.Point.Key.Name}");
                _rows.Clicked += line => of._model.Choose([line.Point]);
                _holder.Children.Clear();
                _holder.Children.Add(_rows.Margin(0, 0, 0, 6));
                _rows.Show(_lines);
            };
        }

        public void Show(IReadOnlyList<LinkLine> lines, bool searched)
        {
            _lines = lines;
            _rows?.Show(lines);
            _empty.Text = lines.Count > 0 ? "" : searched ? L.Get("NoMatches") : L.Get("NoRecords");
        }
    }
}
