using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>连接 and 发现, and what is chosen of either in a column at the left. It fills its window, and its head is in the title bar.</summary>
public sealed partial class InsightPage : Page
{
    public const double ColumnWidth = 220;

    private readonly InsightModel _model;
    private readonly InsightColumn _column;
    private readonly ConnectionsView _connections;
    private readonly DiscoveryView _discoveries;
    private readonly InsightHead _head;

    /// <summary>What takes clicks in the title bar.</summary>
    public IEnumerable<FrameworkElement> Controls => _head.Controls;
    /// <summary>How wide the window's buttons beside the head are.</summary>
    public double Beside { set => _head.Margin = new(0, 0, value + 12, 0); }

    public InsightPage(AppContext app, InsightModel model) : base(app)
    {
        _model = model;
        _column = new(app, _model);
        _connections = new(app, _model);
        _discoveries = new(app, _model);
        _head = new(app, _model);
        ColumnDefinitions.Add(new() { Width = new(ColumnWidth) });
        ColumnDefinitions.Add(new());
        RowDefinitions.Add(new() { Height = new(WindowFrame.BarHeight) });
        RowDefinitions.Add(new());
        Children.Add(_column.At(row: 1));
        Children.Add(_head.At(column: 1));
        Children.Add(Build.Sheet(new Grid { Children = { _connections, _discoveries } }).At(row: 1, column: 1));
        KeyDown += (_, e) =>
        {
            if (e.Key != Windows.System.VirtualKey.Escape || _model.View != InsightView.Discoveries || _model.Discovery.Selection is null) return;
            e.Handled = true;
            _model.Discovery.Select(null);
        };
        app.Life.Hears(Turn, on => model.Turned += on, on => model.Turned -= on);
        app.Life.Hears(Fill, on => model.Connections.Changed += on, on => model.Connections.Changed -= on);
        app.Life.Hears(Fill, on => model.Discovery.Changed += on, on => model.Discovery.Changed -= on);
        app.Life.Hears(Fill, on => model.Subject.Changed += on, on => model.Subject.Changed -= on);
        app.Life.Hears(Fill, on => model.Connections.Rules.Changed += on, on => model.Connections.Rules.Changed -= on);
        foreach (var test in new[] { model.Connections.Test, model.Subject.Test }) app.Life.Hears(Fill, on => test.Changed += on, on => test.Changed -= on);
    }

    protected override void Open(object? target)
    {
        Store.Changed += Fill;
        Store.LatencyChanged += Fill;
        _model.Open();
        if (target is InsightModel.ActiveTarget) _model.ShowActive();
        else if (target is LinkPoint point) _model.Choose([point]);
        else if (target is NetworkPoint network) _model.ShowNetwork(network.Id);
        else if (target is InsightView view || target is string name && Enum.TryParse(name, true, out view)) _model.Enter(view);
    }

    protected override void Close()
    {
        Store.Changed -= Fill;
        Store.LatencyChanged -= Fill;
        _model.Close();
    }

    public override void Find() => _head.Find();
    public void Visit(InsightView view) => _model.Visit(view);
    public void Take() => _column.Take();

    private void Turn()
    {
        // Both stay in the tree: taken out and put back, a list makes all its rows again.
        bool links = _model.View == InsightView.Connections;
        _connections.Visibility = links ? Visibility.Visible : Visibility.Collapsed;
        _discoveries.Visibility = links ? Visibility.Collapsed : Visibility.Visible;
        Fill();
    }

    private void Fill()
    {
        _column.Fill();
        _head.Fill();
        if (_model.View == InsightView.Connections) _connections.Fill();
        else _discoveries.Fill();
    }
}

/// <summary>In the title bar: the way back, which state or period, what it is narrowed to, and the search.</summary>
public sealed partial class InsightHead : Grid
{
    private sealed record Condition(string Title, LinkPoint? Point, InsightProblem? Problem, string? Program, Action Remove);

    /// <summary>What a condition takes with its icon alone.</summary>
    private const double Chip = 62;

    private static readonly (FlowScopeView View, string Label)[] States =
        [(FlowScopeView.All, L.Get("All")), (FlowScopeView.Active, L.Get("ActiveFilter")), (FlowScopeView.Failed, L.Get("Failed")), (FlowScopeView.Refused, L.Get("BlockedFilter"))];

    private readonly AppContext _app;
    private readonly InsightModel _model;
    private readonly Button _back, _network, _state;
    private readonly TextBlock _networkName = Build.Text(), _stateName = Build.Text();
    /// <summary>What the states take side by side, as last seen.</summary>
    private double _statesWidth;
    private readonly Segments<FlowScopeView> _states = new(L.Get("Status"), States, FlowScopeView.All);
    private readonly Segments<DiscoverySpan> _spans = new(L.Get("TimeRange"), [.. Enum.GetValues<DiscoverySpan>().Select(s => (s, DiscoveryModel.Title(s)))], DiscoverySpan.Day);
    private readonly SearchBox _links = new(L.Get("SearchConnections"), double.NaN), _discoveries = new(L.Get("SearchFindings"), double.NaN);
    private readonly Part _chips = new();
    private readonly Grid _search = new();

    public IEnumerable<FrameworkElement> Controls => [_back, _states, _state, _spans, _chips, _network, _search];

    public InsightHead(AppContext app, InsightModel model)
    {
        (_app, _model) = (app, model);
        Padding = new(12, 0, 0, 0);
        _back = Build.Quiet(Build.Row(7, Symbol.Back.View(11, Theme.AccentText), Build.Text(L.Get("Findings"), 13, Theme.AccentText)), model.Return, 8);
        _back.Margin = new(0);
        _back.Height = 32;
        _back.Named(L.Get("BackToFindings"));
        _networkName.MaxWidth = 130;
        _network = Build.MenuButton(_networkName, Networks);
        _state = Build.MenuButton(_stateName, StateMenu);
        _states.Picked += v => model.Connections.View = v;
        _spans.Picked += model.Discovery.Choose;
        _links.Changed += text => model.Connections.Search = text;
        _discoveries.Changed += text => model.Discovery.Search = text;
        var left = Build.Columns("auto,auto,auto,*", 10, _back, new Grid { Children = { _states, _state } }, _spans, _chips.Align(HorizontalAlignment.Left));
        var search = _search;
        search.Children.Add(_links);
        search.Children.Add(_discoveries);
        Children.Add(Build.Columns("*,auto,auto", 10, left, _network, search));
        SizeChanged += (_, e) =>
        {
            search.Width = SearchWidth(e.NewSize.Width);
            Fill();
        };
    }

    private static double SearchWidth(double width) => Math.Clamp(width * (L.Language == "zh" ? 0.22 : 0.29), 126, 240);

    public void Find() => (_model.View == InsightView.Connections ? _links : _discoveries).Take();

    private MenuFlyout StateMenu()
    {
        var flows = _model.Connections;
        var menu = new MenuFlyout();
        foreach (var (view, label) in States) menu.Items.Add(Build.Radio(flows.Loaded ? $"{label} {Format.Count((ulong)flows.Listing.Count(view))}" : label, flows.View == view, () => flows.View = view));
        return menu;
    }

    private MenuFlyout Networks()
    {
        var store = _app.Store;
        string? current = store.Info?.Network?.Id;
        var menu = new MenuFlyout();
        void Add(string text, string? id) => menu.Items.Add(Build.Radio(text, _model.Discovery.Network == id, () => _model.Discovery.Network = id));
        Add(L.Get("AllNetworks"), null);
        foreach (string id in store.Networks.Keys.Where(k => k != current).OrderBy(Called, StringComparer.CurrentCulture).Prepend(current).OfType<string>()) Add(Called(id), id);
        return menu;
    }

    private string Called(string id) => _app.Store.NetworkName(id) ?? Words.Word("scope.local_network");

    private static void Shows(FrameworkElement part, bool on) => part.Visibility = on ? Visibility.Visible : Visibility.Collapsed;

    public void Fill()
    {
        bool links = _model.View == InsightView.Connections;
        var (flows, report) = (_model.Connections, _model.Discovery);
        Shows(_back, links && _model.FromDiscovery);
        Shows(_links, links);
        Shows(_spans, !links);
        Shows(_discoveries, !links);
        Shows(_network, !links);
        var conditions = Conditions();
        double free = ActualWidth - 58 - SearchWidth(ActualWidth) - (_back.Visibility == Visibility.Visible ? _back.ActualWidth + 10 : 0);
        if (_states.ActualWidth > 0) _statesWidth = _states.ActualWidth;
        // With the icons of all that it is narrowed to there may be no room for the states side by side.
        bool apart = _statesWidth + Chip * conditions.Count <= free;
        Shows(_states, links && apart);
        Shows(_state, links && !apart);
        if (links)
        {
            _stateName.Text = States.First(s => s.View == flows.View).Label;
            _state.Named(L.Get("StatusPrefix") + _stateName.Text);
            // The counts go first when the window is narrow.
            bool counts = flows.Loaded && ActualWidth - 130 * conditions.Count > 500;
            foreach (var (view, label) in States) _states.SetLabel(view, label, counts ? Format.Count((ulong)flows.Listing.Count(view)) : null, view == FlowScopeView.Failed && flows.Listing.Alarms);
            _states.Value = flows.View;
        }
        else
        {
            _spans.Value = report.Span;
            _networkName.Text = report.Network is { } id ? Called(id) : L.Get("AllNetworks");
        }
        _links.Follow(flows.Search);
        _discoveries.Follow(report.Search);
        // Without room for a word beside its icon, the icon alone says it.
        double taken = links ? apart ? _statesWidth : _state.ActualWidth : _spans.ActualWidth + _network.ActualWidth;
        double each = Math.Floor((free - taken) / Math.Max(1, conditions.Count) / 10) * 10 - 66;
        _chips.Show((string.Join('\n', conditions.Select(c => $"{c.Title}\t{c.Point?.Key}\t{c.Program}\t{c.Problem?.Id}\t{c.Problem?.Tone}")), Math.Min(each, 190)), () => Chips(conditions, Math.Min(each, 190)));
    }

    private List<Condition> Conditions()
    {
        var (flows, report) = (_model.Connections, _model.Discovery);
        if (_model.View == InsightView.Discoveries)
            return report.Selected is { } problem ? [new(report.Say(problem).Start(Clock.Now), null, problem, null, () => report.Select(null))] : [];
        var found = flows.Filters.Select(p => new Condition(p.Title, p, null, flows.Program(p.Key), () => flows.Clear(p.Axis))).ToList();
        if (flows.Evidence is { } evidence) found.Insert(0, new(evidence.Title, null, null, null, () => flows.Evidence = null));
        return found;
    }

    private StackPanel? Chips(List<Condition> conditions, double room)
    {
        if (conditions.Count == 0) return null;
        var row = Build.Row(6);
        foreach (var c in conditions)
        {
            var name = Build.Text(c.Title, 12.5, null, Build.Medium);
            bool named = room >= 24 || c.Point is null;
            name.MaxWidth = Math.Max(40, room);
            Shows(name, named);
            FrameworkElement? icon = c.Problem?.View(12);
            if (c.Point is { } point)
            {
                var mark = new LinkIcon(_app, 17);
                mark.Show(point, c.Program);
                icon = mark;
            }
            var close = Build.IconButton(Symbol.Close, L.Get("RemovePrefix") + c.Title, c.Remove, 9, 22);
            var parts = Build.Row(6);
            if (icon is not null) parts.Children.Add(icon);
            parts.Children.Add(name);
            parts.Children.Add(close);
            var chip = new Border { Height = 28, CornerRadius = new(4), Padding = new(8, 0, 3, 0), Background = Theme.Accent.Fade(0.12, 0.2).Brush, Child = parts };
            ToolTipService.SetToolTip(chip, c.Title);
            if (c.Point is not null) chip.Menu(() => new() { Items = { Build.Item(L.Get("CopyName"), () => Build.Copy(c.Title), Symbol.Copy) } });
            row.Children.Add(chip);
        }
        return row;
    }
}
