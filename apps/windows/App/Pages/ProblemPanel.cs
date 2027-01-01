using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>One problem: where it was slow or what failed, as far as that is known, and beside it what it did to the sites.</summary>
public sealed partial class ProblemPanel : Grid
{
    private readonly AppContext _app;
    private readonly InsightModel _model;
    private readonly ColumnDefinition _side = new();
    private readonly Part _icon = new(), _measures = new();
    private readonly TextBlock _title = Build.Wrapping("", 18), _when = Build.Text("", 12.5, Theme.Caption), _leg = Build.Text("", 12.5, Theme.Caption, Build.Medium);
    private readonly CurveView _curve = new() { Height = 104 };
    private readonly StackPanel _course;
    private readonly FactList _facts = new(13, 8);
    private readonly NodeActions _actions;
    private readonly TextBlock _sitesTitle = Build.Text("", 12.5, Theme.Caption, Build.Medium), _more = Build.Text("", 12.5, Theme.Caption),
        _appsTitle = Build.Text(L.Get("AppsUsingTheNetworkAtTheTime"), 12.5, Theme.Caption, Build.Medium), _none = Build.Text(L.Get("NoSitesAffected"), 13, Theme.Caption), _kept = Build.Text("", 13, Theme.Caption);
    private readonly LinkLines _apps;
    private readonly Grid _connections;
    private LinkLines? _sites;
    private readonly StackPanel _sitesHolder = new();
    private InsightProblem? _problem;
    private bool _wide;

    public ulong Id { get; }

    public ProblemPanel(AppContext app, InsightModel model, ulong id)
    {
        (_app, _model, Id) = (app, model, id);
        _title.FontWeight = Build.Semibold;
        _title.MaxLines = 2;
        _title.TextTrimming = TextTrimming.CharacterEllipsis;
        _course = Build.Column(8, _leg, _curve);
        _actions = new(app, model) { Margin = new(20, 0, 20, 16) };
        var names = Build.Column(2, _title, _when);
        names.VerticalAlignment = VerticalAlignment.Center;
        var cause = Build.Column(15, Build.Columns("auto,*", 13, _icon, names), _course, _measures, _facts);
        var scroll = new WholeScroll(cause, new(20, 18, 20, 14));

        foreach (var title in new[] { _sitesTitle, _more, _appsTitle, _none }) title.Margin = new(10, 0, 10, 4);
        _apps = Lines(new(36, 24, 56));
        var effects = Build.Column(0, _sitesTitle, _sitesHolder, _more, _appsTitle, _apps, _none);
        var open = Build.Quiet(Build.Columns("*,auto,auto", 8, Build.Text(L.Get("Connections")), _kept, Symbol.Right.View(9, Theme.Caption)), () =>
        {
            if (_problem is { } p) _ = model.ShowConnections(p);
        }, 10);
        open.Height = 36;
        open.Margin = new(0);
        _connections = Build.Rows("auto,auto", 5, Build.Rule().Margin(10, 0, 10, 0), open);
        _connections.Margin = new(8, 0, 8, 6);
        var beside = Build.Rows("*,auto", 0, new WholeScroll(effects, new(8, 16, 8, 8)), _connections);

        ColumnSpacing = 12;
        ColumnDefinitions.Add(new());
        ColumnDefinitions.Add(_side);
        Children.Add(Build.Card(Build.Rows("*,auto", 0, scroll, _actions)));
        Children.Add(Build.Card(beside).At(column: 1));
        SizeChanged += (_, e) =>
        {
            _curve.Height = Math.Clamp(e.NewSize.Height - 226, 104, 200);
            _side.Width = new(Math.Clamp(Math.Round(e.NewSize.Width * 0.38), 218, 400));
            if (_wide == e.NewSize.Width > 640 && _sites is not null) return;
            _wide = e.NewSize.Width > 640;
            _sitesHolder.Children.Clear();
            _sitesHolder.Children.Add(_sites = Lines(new(36, 24, 0, _wide ? 58 : 0)));
            if (_problem is { } p) Show(p);
        };
    }

    private LinkLines Lines(LinkLook look)
    {
        var lines = new LinkLines(_app, look);
        lines.Clicked += line => _model.Choose([line.Point]);
        return lines;
    }

    private static void Shows(FrameworkElement part, bool on) => part.Visibility = on ? Visibility.Visible : Visibility.Collapsed;

    public void Show(InsightProblem p)
    {
        _problem = p;
        var report = _model.Discovery;
        var words = report.Say(p);
        _icon.Show((p.Object, p.Site), () => Icon(p));
        (_title.Text, _when.Text) = (words.Headline, words.Full(Clock.Now));
        var curve = report.Detail?.Problem.Id == p.Id ? report.Detail.Curve : null;
        bool drawn = curve?.Points.Any(m => m.MedianMs is not null) == true;
        Shows(_course, drawn);
        if (drawn && !ReferenceEquals(curve, _course.Tag))
        {
            _course.Tag = curve;
            _leg.Text = ProblemWords.Leg(curve!.Leg);
            _curve.Show(curve, curve.Points[0].StartMs, curve.Points[^1].StartMs + curve.Points[^1].DurationMs, (p.StartedMs, Math.Max(p.StartedMs + 1, p.LastMs)), p.IsRunning);
        }
        _measures.Show(string.Join('\n', p.Shown), () => p.Shown.Count > 0 ? Measures(p.Shown) : null);
        _facts.Show([.. words.Facts.Select(f => new Fact(f.Label, f.Value, f.Bad ? Theme.Danger : null))]);
        bool node = p.IsRunning && p.Object.Kind == ConclusionObjectKind.Node;
        Shows(_actions, node);
        if (node) _actions.Show(p.Object.Name);
        Effects(p);
        _kept.Text = L.Count("Entry", report.Kept, grouped: true);
        Shows(_connections, report.Kept > 0);
    }

    private FrameworkElement Icon(InsightProblem p)
    {
        if (p.Site is { } site)
        {
            var icon = new LinkIcon(_app, 38);
            icon.Show(LinkPoint.Of(site));
            return icon;
        }
        var sign = p.Kind == InsightProblemKind.CaptivePortal && p.Object.Kind == ConclusionObjectKind.Network ? Symbol.Open : Signs.Of(p.Object, _app.Store);
        return new Border { Width = 38, Height = 38, CornerRadius = new(8), Background = Theme.AccentText.Fade(0.13, 0.18).Brush, Child = sign.View(18, Theme.AccentText).Align(HorizontalAlignment.Center) };
    }

    private Grid Measures(IReadOnlyList<InsightProblemMeasure> measures)
    {
        double limit = Meter.Limit(measures.Select(m => m.Time()));
        return Build.Columns(string.Join(',', measures.Select(_ => "*")), 22, [.. measures.Select(m =>
        {
            FrameworkElement name = Build.Text(m is { Leg: InsightLeg.Node, Outbound: { } o } ? _app.Store.Summary.Label(o) : ProblemWords.Leg(m.Leg), 12.5, Theme.Caption);
            if (m is { Leg: InsightLeg.Node, Outbound: { } way }) name = Build.Quiet(name, () => _model.Choose([LinkPoint.Exit(way, _app.Store.Summary.Label(way))]), 4).Align(HorizontalAlignment.Left);
            var figure = Build.Text("", 19, m.NowMs is null ? Theme.T4 : null, Build.Semibold);
            Build.Figure(figure, m.NowMs is { } ms ? Format.Ms(ms) : "—", 12);
            var meter = new Meter();
            meter.Show(m.NowMs, m.UsualMs, limit, m.Slow == true ? Theme.Reject : Theme.LegNode);
            if (m.UsualMs is { } usual) ToolTipService.SetToolTip(meter, L.Get("TypicalPrefix") + Format.Ms(usual));
            var all = Build.Column(3, name, figure, meter);
            all.MaxWidth = 200;
            return all;
        })]);
    }

    private void Effects(InsightProblem p)
    {
        if (_sites is null) return;
        var sites = p.Sites ?? [];
        var apps = p.Apps ?? [];
        double limit = Meter.Limit(sites.Select(s => s.Response));
        var hit = sites.Select(s => s.Condition).Where(c => c != InsightCondition.Fine).Distinct().ToList();
        _sitesTitle.Text = hit switch { [] => L.Get("SitesInUseAtTheTime"), [InsightCondition.Slow] => L.Get("SlowerSites"), [InsightCondition.Failing] => L.Get("UnreachableSites"), _ => L.Get("AffectedSites") };
        _sites.Show([.. sites.Select(s => new LinkLine(LinkPoint.Of(s.Site))
        {
            Condition = s.Condition, Note = s.Condition switch { InsightCondition.Failing => L.F("FailuresOutOf", s.Failed, s.Flows), InsightCondition.Slow => "", _ => null },
            Value = s.Condition is InsightCondition.Failing or InsightCondition.Fine ? null : s.Response.NowMs is { } ms ? Format.Ms(ms) : "—",
            Time = s.Condition is InsightCondition.Failing or InsightCondition.Fine ? null : s.Response, Limit = limit, Slow = true,
        })]);
        _more.Text = L.F("MoreItems", p.SitesTotal - Math.Min(p.SitesTotal, (ulong)sites.Count));
        _apps.Show([.. apps.Select(a =>
        {
            var origin = LinkPoint.Of(_model.Discovery.Origin(a));
            return new LinkLine(origin) { Value = Format.Bytes(a.DownloadedBytes + a.UploadedBytes), Program = _model.Connections.Program(origin.Key) };
        })]);
        Shows(_sitesTitle, sites.Count > 0);
        Shows(_more, p.SitesTotal > (ulong)sites.Count);
        Shows(_appsTitle, apps.Count > 0);
        _appsTitle.Margin = new(10, sites.Count > 0 ? 16 : 0, 10, 4);
        Shows(_none, sites.Count + apps.Count == 0);
    }
}
