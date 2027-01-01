using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Shapes;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>Below the table: how the app, site or outbound it is narrowed to is doing, and what can be done about it.</summary>
public sealed partial class SubjectPanel : Grid
{
    private readonly AppContext _app;
    private readonly InsightModel _model;
    private readonly LinkIcon _icon;
    private readonly TextBlock _name = Build.Text("", 15, null, Build.Semibold).Whole(), _said = Build.Text("", 12.5).Whole(), _listed = Heading(""), _none = Build.Text(L.Get("NoRecords"), 12.5, Theme.Caption);
    private readonly Button _status;
    private readonly FactList _facts = new(12.5, 4);
    private readonly Part _middle = new();
    private readonly LinkLines _ways, _links;
    private readonly StackPanel _side, _both = Build.Column(14);
    private readonly WholeScroll _scroll = new(null, new(0, 0, Build.Bar, 0));
    private readonly NodeActions _actions;
    private readonly Grid _identity, _columns = new() { ColumnSpacing = 22, RowSpacing = 10 };
    private Action? _act;
    private int _room;
    /// <summary>What stands below the times, when the middle shares a column that scrolls.</summary>
    private double _below;

    public SubjectPanel(AppContext app, InsightModel model, Action close)
    {
        (_app, _model) = (app, model);
        BorderBrush = Theme.Line.Brush;
        BorderThickness = new(0, 1, 0, 0);
        Height = Math.Min(280, 214 * Build.TextScale);
        _icon = new(app, 36);
        _actions = new(app, model);
        _ways = new(app, new(30, 0, 0, 72));
        _links = new(app, new(30, 20, 56));
        // Their plates reach past the words, which stand under the heading.
        _ways.Margin = _links.Margin = new(-10, 0, 0, 0);
        _ways.Clicked += line => model.Choose([line.Point]);
        // A site narrows the list further; what was chosen stays.
        _links.Clicked += line =>
        {
            model.Connections.Axis = FlowAxis.Site;
            if (!model.Connections.IsChosen(line.Point.Key)) model.Connections.Toggle(line.Point);
        };
        _status = Build.Quiet(_said, () => _act?.Invoke(), 6).Align(HorizontalAlignment.Left);
        _status.Height = 20;
        var names = Build.Column(0, _name, _status);
        names.VerticalAlignment = VerticalAlignment.Center;
        _facts.VerticalAlignment = VerticalAlignment.Top;
        _identity = Build.Rows("auto,*", 10, Build.Columns("auto,*", 10, _icon, names), _facts);
        _side = Build.Column(2, _listed, _none, _ways, _links);
        Children.Add(_columns.Margin(16, 13, 16, 12));
        Children.Add(Build.IconButton(Symbol.Close, L.Get("CloseDetails"), close, 11, 26).Align(HorizontalAlignment.Right, VerticalAlignment.Top).Margin(0, 6, 6, 0));
        SizeChanged += (_, e) => Lay(e.NewSize.Width);
    }

    private static TextBlock Heading(string text) => Build.Text(text, 12.5, Theme.Caption, Build.Medium);

    /// <summary>Three columns; in a narrow window the last two share one that scrolls. What can be done always shows.</summary>
    private void Lay(double width)
    {
        int room = width > 1000 ? 3 : width >= 700 ? 2 : 1;
        if (room == _room) return;
        _room = room;
        _columns.Children.Clear();
        _both.Children.Clear();
        _scroll.Content = null;
        _columns.ColumnDefinitions.Clear();
        _columns.RowDefinitions.Clear();
        double[] widths = room switch { 3 => [230, 0, 360], 2 => [190, 0, 280], _ => [184, 0] };
        foreach (double w in widths) _columns.ColumnDefinitions.Add(new() { Width = w > 0 ? new(w) : new(1, GridUnitType.Star) });
        _columns.RowDefinitions.Add(new());
        _columns.RowDefinitions.Add(new() { Height = GridLength.Auto });
        SetRowSpan(_identity, 2);
        _columns.Children.Add(_identity);
        int last = room == 1 ? 1 : 2;
        if (room == 1)
        {
            _both.Children.Add(_middle);
            _both.Children.Add(_side);
            _scroll.Content = _both;
        }
        else
        {
            SetRowSpan(_middle, 2);
            _columns.Children.Add(_middle.At(column: 1));
            _scroll.Content = _side;
        }
        _middle.Height = _room == 1 ? 118 + _below : double.NaN;
        _columns.Children.Add(_scroll.At(column: last));
        _columns.Children.Add(_actions.At(1, last));
    }

    public void Show(LinkPoint point, FlowListing listing)
    {
        var live = SubjectLive.Of(listing.Within, point.Key, _model.Subject.IsDirect, _model.Discovery.Troubles);
        _below = _model.Subject.Answer is SubjectAnswer.Site && !live.Fails && live.Hosts.Count > 0 ? 38 + 24 * live.Hosts.Count : 0;
        if (_room == 1) _middle.Height = 118 + _below;
        _icon.Show(point, _model.Connections.Program(point.Key));
        _name.Text = point.Title;
        switch (_model.Subject.Answer)
        {
            case SubjectAnswer.Site(var detail):
                Site(SubjectLive.Tested(live.Going(detail), _model.Subject.Test.Tested?.Way), live);
                break;
            case SubjectAnswer.Exit(var use, var curve, var sites):
                Exit(use, curve, sites, live);
                break;
            case SubjectAnswer.App(var origin, var hours):
                App(origin, hours, live);
                break;
            default:
                Status("", Theme.Caption);
                _facts.Show([.. Rates(live)]);
                _middle.Show((point.Key, _model.Subject.Empty), () => _model.Subject.Empty ? null : Build.Reading(20));
                List(null, [], []);
                break;
        }
        _actions.Visibility = _model.Subject.Answer is SubjectAnswer.Site or SubjectAnswer.Exit ? Visibility.Visible : Visibility.Collapsed;
    }

    private void Status(string text, Tint tint, Action? act = null)
    {
        (_said.Text, _said.Foreground, _act) = (text, tint.Brush, act);
        _status.IsHitTestVisible = _status.IsTabStop = act is not null;
        _status.Visibility = text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    /// <summary>How many hosts are in trouble: red only when the list has it red.</summary>
    private void Hosts(SubjectLive live) => Status(live.Troubled!.Words, live.Trouble is null ? Theme.Caption : Theme.Danger, () => _model.Connections.View = FlowScopeView.Failed);

    private static Grid Troubled(SubjectLive live) =>
        Build.Rows("auto,*", 4, Heading(live.Hosts.All(h => h.Broken) ? L.Get("DomainsWithInterruptedTransfers") : L.Get("UnreachableDomains")), new WholeScroll(new TroubledHosts(live.Hosts, live.Trouble is not null), new(0, 0, Build.Bar, 0)));

    private static Fact[] Blocked(SubjectLive live) => live.Blocked > 0 ? [new(L.Get("DNSBlocking"), L.Count("Domain", live.Blocked))] : [];
    private static Fact[] Rates(SubjectLive live) => [new(L.Get("Now"), Format.Rate(live.Down), Up: false), new("", Format.Rate(live.Up), Up: true)];
    private static Fact[] Day(ulong down, ulong up) => [new(L.Get("FullDay"), Format.Bytes(down), Up: false), new("", Format.Bytes(up), Up: true)];

    private void List(string? title, IReadOnlyList<LinkLine> ways, IReadOnlyList<LinkLine> links)
    {
        _listed.Text = title ?? "";
        _side.Visibility = title is null ? Visibility.Collapsed : Visibility.Visible;
        _none.Visibility = ways.Count + links.Count == 0 ? Visibility.Visible : Visibility.Collapsed;
        _ways.Show(ways);
        _links.Show(links);
    }

    private static Grid Titled(string title, FrameworkElement? body) => Build.Rows("auto,*", 10, Heading(title), body ?? Build.Text(L.Get("TooFewSamples"), 12.5, Theme.Caption).Align(HorizontalAlignment.Left, VerticalAlignment.Top));

    // A site

    private void Site(InsightSiteDetail detail, SubjectLive live)
    {
        var usage = detail.Usage;
        if ((live.Trouble?.Problem ?? _model.Discovery.Running(usage.Problem)) is { } problem) Status(_model.Discovery.Say(problem).Title, Marks.Words(problem.Marked), () => _model.ShowProblem(problem.Id));
        else if (live.Troubled is not null) Hosts(live);
        else Status(usage.Flows == 0 && live.Total == 0 ? L.Get("NoConnections") : L.Get("Normal"), Theme.Caption);
        List<Fact> facts = [];
        var (exit, rule) = live.Stands(detail);
        if (exit is not null) facts.Add(new(L.Get("Outbound"), _app.Store.Summary.Label(exit)));
        if (rule is not null) facts.Add(new(Words.Rule, rule));
        _facts.Show([.. facts, .. Blocked(live), .. Day(usage.DownloadedBytes, usage.UploadedBytes)]);

        string name = usage.Site.Name ?? usage.Site.Key;
        var way = detail.Outbounds.FirstOrDefault();
        if (live.Fails) _middle.Show((name, string.Join('|', live.Hosts), live.Trouble is null), () => Troubled(live));
        else
        {
            bool known = way is { Response.NowMs: not null, Segments.Count: > 0 };
            _middle.Show((name, known, way?.Response, detail.SlowIn, string.Join('|', way?.Segments ?? []), string.Join('|', live.Hosts), live.Trouble is null), () =>
            {
                var times = Titled(L.F("TimeToOpen", name), known ? new WayTimes(way!, detail.SlowIn) : null);
                return live.Troubled is null ? times : Build.Rows("auto,*", 14, times, Troubled(live));
            });
        }

        double limit = Meter.Limit(detail.Outbounds.Select(o => o.Response));
        List(L.Get("OutboundList"), [.. detail.Outbounds.Select(o =>
        {
            bool current = o.Current == true, slow = (o.Condition != InsightCondition.Fine || current && usage.Condition != InsightCondition.Fine) && o.Response.NowMs > (o.Response.UsualHighMs ?? o.Response.UsualMs);
            return new LinkLine(LinkPoint.Exit(o.Outbound, _app.Store.Summary.Label(o.Outbound)))
            {
                Strong = current, Note = current ? L.Get("CurrentlyUsing") : null, Condition = current ? InsightCondition.Fine : o.Condition, Value = o.Response.NowMs is { } ms ? Format.Ms(ms) : "—",
                Time = o.Response, Limit = limit, Slow = slow,
            };
        })], []);
        _actions.Show(detail, live);
    }

    // An outbound

    private void Exit(InsightOutboundUse use, InsightCurve? curve, IReadOnlyList<InsightSiteUsage> sites, SubjectLive live)
    {
        ulong now = Clock.Now;
        var problem = _model.Discovery.Running(use.Problem);
        var trouble = _model.Discovery.Trouble(use.Outbound);
        if (problem is not null)
        {
            var words = _model.Discovery.Say(problem);
            Status(string.Join(L.Get("Comma"), new[] { words.State, words.When(now) }.Where(s => s is not null)), Marks.Words(problem.Marked), () => _model.ShowProblem(problem.Id));
        }
        else if (live.Fails) Hosts(live);
        else if (use.Flows == 0 && live.Total == 0) Status(L.Get("NoConnections"), Theme.Caption);
        // Slower than usual, but not found to be a problem: the two numbers below say it.
        else Status(use.Time.NowMs > use.Time.UsualHighMs ? "" : L.Get("Normal"), Theme.Caption);
        // What got through before it failed says nothing of now.
        double? time = trouble?.Kind == InsightProblemKind.Failing ? null : use.Time.NowMs;
        List<Fact> facts =
        [
            new(L.Get("Latency"), time is { } ms ? Format.Ms(ms) : "—", After: use.Time.UsualMs is { } usual ? L.Get("TypicalPrefix") + Format.Ms(usual) : null),
            new(L.Get("Unreachable"), live.Hosts.Count > 0 ? L.Count("Domain", live.Hosts.Count) : L.Get("None")),
        ];
        if (use.Udp is { } udp) facts.Add(new("UDP", udp ? L.Get("Available") : L.Get("Unavailable")));
        _facts.Show([.. facts, .. Day(use.DownloadedBytes, use.UploadedBytes)]);

        string title = use.Direct == true ? L.Get("ConnectionLatency") : ProblemWords.Leg(InsightLeg.Node);
        bool known = curve?.Points.Any(p => p.MedianMs is not null) == true;
        _middle.Show((use.Outbound, known, known ? curve!.Points[^1] : null, problem?.StartedMs), () =>
        {
            if (!known) return Titled(title, null);
            ulong first = curve!.Points[0].StartMs, end = curve.Points[^1].StartMs + curve.Points[^1].DurationMs;
            // A stretch that began an hour ago would be a sliver of the day.
            ulong start = problem is null ? first : Math.Max(first, problem.StartedMs - Math.Min(problem.StartedMs, Math.Max(45 * Traffic.MinuteMs, end - Math.Min(end, problem.StartedMs))));
            var view = new CurveView();
            view.Show(curve, start, end, problem is null ? null : (problem.StartedMs, Math.Max(problem.StartedMs + 1, problem.LastMs)), true);
            return Titled(title, view);
        });
        List(L.F("SitesUsingThisRoute", use.Sites), [], Sorted(sites.Select(s => new LinkLine(LinkPoint.Of(s.Site))
        {
            Condition = live.Condition(s.Site), Troubled = live.Sites.GetValueOrDefault(s.Site.Key), Value = s.Response.NowMs is { } t ? Format.Ms(t) : "—",
        })));
        _actions.Show(use.Outbound);
    }

    // An app

    private void App(InsightOrigin origin, IReadOnlyList<InsightAppPoint> hours, SubjectLive live)
    {
        int slow = (origin.Sites ?? []).Count(s => live.Condition(s.Site) == InsightCondition.Slow);
        if (live.Troubled is not null && (live.Fails || live.Trouble?.Condition == InsightCondition.Failing || slow == 0)) Hosts(live);
        else Status(slow > 0 ? L.F("SitesThatSlowedDown", slow) : L.Get("Normal"), slow > 0 ? Theme.Warning : Theme.Caption);
        _facts.Show([.. Rates(live), .. Blocked(live), .. Day(origin.DownloadedBytes, origin.UploadedBytes)]);
        // Only an app's hours are kept, not a system process's.
        _middle.Show((origin.Key, hours.Count, hours.LastOrDefault()), () => hours.Count > 0 ? new HourBars(hours) : null);
        List(L.Get("SitesContacted"), [], Sorted((origin.Sites ?? []).Select(s => new LinkLine(LinkPoint.Of(s.Site))
        {
            Condition = live.Condition(s.Site), Troubled = live.Sites.GetValueOrDefault(s.Site.Key), Value = Format.Bytes(s.DownloadedBytes + s.UploadedBytes),
        })));
    }

    /// <summary>The ones with something wrong first; the rest as the kernel ordered them.</summary>
    private static IReadOnlyList<LinkLine> Sorted(IEnumerable<LinkLine> sites) =>
        [.. sites.OrderByDescending(s => s.Condition == InsightCondition.Failing ? 3 : s.Condition == InsightCondition.Slow ? 2 : s.Troubled is not null ? 1 : 0)];

    /// <summary>An app's day by the hour.</summary>
    private sealed partial class HourBars : Grid
    {
        private readonly IReadOnlyList<InsightAppPoint> _hours;
        private readonly Canvas _plot = new() { Background = Theme.T1.Fade(0).Brush };
        private readonly TextBlock _title = Heading(L.Get("TrafficOverHours")), _reading = Build.Text("", 12.5);
        private readonly List<(Rectangle Down, Rectangle Up)> _bars = [];

        public HourBars(IReadOnlyList<InsightAppPoint> hours)
        {
            _hours = hours;
            foreach (var _ in hours)
            {
                var bar = (new Rectangle { Fill = Theme.DownBar.Brush, RadiusX = 2, RadiusY = 2 }, new Rectangle { Fill = Theme.UpBar.Brush, RadiusX = 1.5, RadiusY = 1.5 });
                _bars.Add(bar);
                _plot.Children.Add(bar.Item1);
                _plot.Children.Add(bar.Item2);
            }
            var foot = Build.Columns("*,auto", 0, Build.Text(Format.HourMinute(hours[0].StartMs), 11, Theme.Caption), Build.Text(L.Get("Now"), 11, Theme.Caption));
            Children.Add(Build.Rows("auto,*,auto", 6, Build.Row(12, _title, _reading), _plot, foot));
            _plot.SizeChanged += (_, _) => Lay();
            _plot.PointerMoved += (_, e) => Read((int)Math.Clamp(e.GetCurrentPoint(_plot).Position.X / _plot.ActualWidth * _hours.Count, 0, _hours.Count - 1));
            _plot.PointerExited += (_, _) => Read(null);
        }

        private void Lay()
        {
            double height = _plot.ActualHeight, step = _plot.ActualWidth / _hours.Count, width = Math.Max(1, Math.Min(14, step - 2));
            double most = Math.Max(1, _hours.Max(h => (double)(h.Counts.DownloadedBytes + h.Counts.UploadedBytes)));
            for (int i = 0; i < _bars.Count; i++)
            {
                var (down, up) = _bars[i];
                var counts = _hours[i].Counts;
                double x = step * i + (step - width) / 2;
                down.Width = up.Width = width;
                down.Height = Math.Max(counts.DownloadedBytes == 0 ? 1 : 2, (height - 1) * counts.DownloadedBytes / most);
                up.Height = (height - 1) * counts.UploadedBytes / most;
                up.Visibility = up.Height >= 1 ? Visibility.Visible : Visibility.Collapsed;
                Canvas.SetLeft(down, x);
                Canvas.SetLeft(up, x);
                Canvas.SetTop(down, height - down.Height);
                Canvas.SetTop(up, Math.Max(0, height - down.Height - up.Height - 1));
            }
        }

        private void Read(int? at)
        {
            for (int i = 0; i < _bars.Count; i++) _bars[i].Down.Opacity = _bars[i].Up.Opacity = at is null || at == i ? 1 : 0.45;
            _reading.Text = at is { } hour ? $"{Format.HourMinute(_hours[hour].StartMs)}   ↓ {Format.Bytes(_hours[hour].Counts.DownloadedBytes)}   ↑ {Format.Bytes(_hours[hour].Counts.UploadedBytes)}" : "";
        }
    }
}
