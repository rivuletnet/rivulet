using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>Which of the two pages shows, and under it what there is to choose of it: apps, sites and outbounds, or the problems.</summary>
public sealed partial class InsightColumn : Grid
{
    private readonly InsightModel _model;
    private readonly SideList<InsightView> _pages = new(InsightView.Connections);
    private readonly InfoBadge _pressing = new() { Background = Theme.Warning.Brush, Visibility = Visibility.Collapsed };
    private readonly SubjectList _subjects;
    private readonly ProblemList _problems;

    public InsightColumn(AppContext app, InsightModel model)
    {
        _model = model;
        (_subjects, _problems) = (new(app, model), new(model.Discovery));
        _pages.Add(InsightView.Connections, new SideRow(Symbol.List, L.Get("Connections")));
        _pages.Add(InsightView.Discoveries, Build.Columns("*,auto", 6, new SideRow(Signs.Insight, L.Get("Findings")), _pressing));
        _pages.Call(InsightView.Connections, L.Get("Connections"));
        _pages.Picked += model.Visit;
        _pages.Again += model.Visit;
        var line = Build.Rule();
        line.Margin = new(16, 6, 16, 0);
        RowDefinitions.Add(new() { Height = GridLength.Auto });
        RowDefinitions.Add(new() { Height = GridLength.Auto });
        RowDefinitions.Add(new());
        Children.Add(_pages.Margin(0, 7, 0, 0));
        Children.Add(line.At(1));
        Children.Add(_subjects.At(2));
        Children.Add(_problems.At(2));
    }

    /// <summary>Gives the page that shows the focus.</summary>
    public void Take() => _pages.Take();

    public void Fill()
    {
        bool links = _model.View == InsightView.Connections;
        int pressing = _model.Discovery.Pressing;
        _pages.Value = _model.View;
        _pressing.Value = pressing;
        _pressing.Visibility = pressing > 0 ? Visibility.Visible : Visibility.Collapsed;
        _pages.Call(InsightView.Discoveries, pressing > 0 ? L.F("FindingsActiveIssues", pressing) : L.Get("Findings"));
        _subjects.Visibility = links ? Visibility.Visible : Visibility.Collapsed;
        _problems.Visibility = links ? Visibility.Collapsed : Visibility.Visible;
        if (links) _subjects.Fill();
        else _problems.Fill();
    }
}

/// <summary>The apps, sites or outbounds of the connections listed. Each narrows the table, and one of each kind can hold at once.</summary>
public sealed partial class SubjectList : Grid
{
    private const string All = "all";

    private readonly ConnectionsModel _model;
    private readonly InsightModel _insight;
    private readonly Segments<FlowAxis> _axes = new(L.Get("BrowseByObject"), [(FlowAxis.Source, Words.Kind(ConclusionObjectKind.App)), (FlowAxis.Site, Words.Kind(ConclusionObjectKind.Site)), (FlowAxis.Exit, L.Get("Outbound"))], FlowAxis.Source);
    private readonly Rows<LinkLine> _rows;
    private readonly LinkPoint _all = new(new(FlowAxis.Source, "\0"), L.Get("All"));
    /// <summary>The pointer is over the list: nothing moves under it.</summary>
    private bool _over;
    /// <summary>Other things are listed than before.</summary>
    private bool _turned;

    public SubjectList(AppContext app, InsightModel model)
    {
        (_insight, _model) = (model, model.Connections);
        _axes.HorizontalAlignment = HorizontalAlignment.Center;
        _axes.Picked += axis =>
        {
            _turned = true;
            _model.Axis = axis;
        };
        _rows = new(() => new SubjectRow(app), Key, selection: ListViewSelectionMode.Single, news: NewRows.First);
        _rows.Selected += () =>
        {
            var line = _rows.Current;
            if (line is null || line.Point == _all) _model.Clear(_model.Axis);
            else if (!_model.IsChosen(line.Point.Key)) _model.Toggle(line.Point);
        };
        _rows.PointerEntered += (_, _) => _over = true;
        _rows.PointerExited += (_, _) => _over = false;
        _rows.View.ContextRequested += (_, e) =>
        {
            if (_rows.ItemOf(e.OriginalSource) is not { } line || line.Point == _all) return;
            e.Handled = true;
            var menu = new MenuFlyout
            {
                Items =
                {
                    Build.Item(L.Get("ShowOnlyThis"), () => _model.Follow([line.Point], _model.View), Symbol.Filter),
                    Build.Item(L.Get("CopyName"), () => Build.Copy(line.Point.Title), Symbol.Copy),
                },
            };
            if (RerouteMenu.Of(this, app, line.Point, _model.Listing.Within.Where(r => r.Of(FlowAxis.Site).Key == line.Point.Key).MaxBy(r => r.Flow.StartedMs)) is { } ways) menu.Items.Insert(1, ways);
            if (e.TryGetPosition(_rows, out var at)) menu.ShowAt(_rows, new Microsoft.UI.Xaml.Controls.Primitives.FlyoutShowOptions { Position = at });
            else menu.ShowAt((FrameworkElement)e.OriginalSource);
        };
        RowDefinitions.Add(new() { Height = new(46) });
        RowDefinitions.Add(new());
        Children.Add(_axes);
        Children.Add(_rows.At(1));
    }

    private string Key(LinkLine line) => line.Point == _all ? All : $"{line.Point.Key.Kind}:{line.Point.Key.Name}";

    public void Fill()
    {
        var groups = _model.Listing.Groups;
        if (_turned || _model.Axis != _axes.Value) _rows.ToStart();
        else if (_over || !_rows.Following)
        {
            // What came since stands behind the others.
            var places = _rows.Items.Index().ToDictionary(x => x.Item.Point.Key, x => x.Index);
            groups = [.. groups.OrderBy(g => places.GetValueOrDefault(g.Point.Key, int.MaxValue))];
        }
        _turned = false;
        _axes.Value = _model.Axis;
        _rows.Show([
            new(_all) { Value = $"{_model.Listing.Ungrouped}" },
            .. groups.Select(g => new LinkLine(g.Point)
            {
                Value = $"{g.Count}", Troubled = _model.View == FlowScopeView.Failed ? null : g.Troubled, Condition = g.Trouble?.Condition ?? InsightCondition.Fine,
                Said = g.Trouble is { } trouble ? _insight.Discovery.Say(trouble.Problem).Title : null,
                Program = g.Point.Axis == FlowAxis.Source ? _model.Program(g.Point.Key) : null,
            }),
        ], still: _over);
        _rows.Select(_model.Chosen(_model.Axis) is { } chosen ? Key(new(chosen)) : All);
    }

    /// <summary>One of them; the first stands for all.</summary>
    private sealed partial class SubjectRow : Grid, IRow<LinkLine>
    {
        private readonly LinkRow _row;
        private readonly SideRow _all = new(Symbol.List, L.Get("All"));

        public SubjectRow(AppContext app)
        {
            Height = 34;
            _row = new(app, new(34, 20, Marks: true, End: Build.Bar));
            _all.Margin = new(11, 0, Build.Bar, 0);
            _all.VerticalAlignment = VerticalAlignment.Center;
            Children.Add(_row);
            Children.Add(_all);
        }

        public void Show(LinkLine line)
        {
            bool all = line.Point.Key.Name == "\0";
            _all.Visibility = all ? Visibility.Visible : Visibility.Collapsed;
            _row.Visibility = all ? Visibility.Collapsed : Visibility.Visible;
            if (all) _all.Count = ulong.Parse(line.Value!, System.Globalization.CultureInfo.InvariantCulture);
            else _row.Show(line);
            AutomationProperties.SetName(this, all ? L.Get("AllPrefix") + line.Value : AutomationProperties.GetName(_row));
        }
    }
}

/// <summary>The problems, those that hold now first and the others under their day.</summary>
public sealed partial class ProblemList : Grid
{
    private readonly DiscoveryModel _model;
    private readonly SideList<ulong> _list = new(0);
    private readonly TextBlock _empty = Build.Text("", 13, Theme.Caption).Align(HorizontalAlignment.Center);
    private readonly Dictionary<ulong, ProblemRow> _rows = [];
    private List<string> _order = [];

    public ProblemList(DiscoveryModel model)
    {
        _model = model;
        _list.Picked += id => model.Select(id);
        _list.Again += _ => model.Select(null);
        Children.Add(_list);
        Children.Add(_empty);
    }

    public void Fill()
    {
        ulong now = Clock.Now;
        var found = _model.Found;
        _empty.Text = !_model.Loaded || found.Count > 0 ? "" : _model.Search.Trim().Length == 0 ? L.Get("NoIssues") : L.Get("NoMatchingIssues");
        var days = Problems.ByDay(found, now);
        List<string> order = [.. days.SelectMany(d => d.Problems.Select(p => $"{p.Id}").Prepend(d.Title))];
        bool same = order.SequenceEqual(_order);
        _order = order;
        _list.Value = _model.Selection ?? 0;
        foreach (var p in days.SelectMany(d => d.Problems))
        {
            if (!_rows.TryGetValue(p.Id, out var row)) _rows[p.Id] = row = new();
            row.Show(_model.Say(p), now);
        }
        if (!same) _list.Lay(() =>
        {
            foreach (var (title, problems) in days)
            {
                _list.Heading(title);
                foreach (var p in problems) _list.Add(p.Id, _rows[p.Id]);
            }
        });
        foreach (var p in days.SelectMany(d => d.Problems)) _list.Call(p.Id, _rows[p.Id].Said);
    }

    private sealed partial class ProblemRow : Grid
    {
        private readonly FontIcon _mark = new() { FontSize = 13, IsTextScaleFactorEnabled = false };
        private readonly TextBlock _title = Build.Text().Whole(), _when = Build.Text("", 12, Theme.Caption);

        public string Said => L.F("CommaPair", _title.Text, _when.Text);

        public ProblemRow() => Children.Add(Build.Columns("18,*", 10, _mark, Build.Column(1, _title, _when)).Margin(0, 5, 0, 6));

        public void Show(ProblemWords words, ulong now)
        {
            _mark.Glyph = Marks.Of(words.Problem).Font;
            _mark.Foreground = Marks.Tint(words.Problem.Tone).Brush;
            (_title.Text, _when.Text) = (words.Title, words.When(now));
        }
    }
}
