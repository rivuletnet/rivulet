using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>Groups and subscriptions on the left, the nodes of the chosen one as tiles on the right.</summary>
public sealed partial class NodesPage : Page
{
    private readonly NodesModel _model;
    private readonly ScopeList _scopes;
    private readonly Rows<string> _tiles;
    private readonly TextBlock _title = Build.Text("", 17, null, Build.Semibold), _caption = Build.Text("", 11.5, Theme.Caption);
    private readonly TextBlock _empty = Build.Text("", 13, Theme.Caption);
    private readonly SearchBox _search = new(L.Get("SearchNodes"), 190);
    private readonly TextBlock _testLabel = Build.Text("", 12.5);
    private readonly Button _test, _options, _update;
    private readonly Grid _head;
    private readonly ColumnDefinition _side = new();
    private int _columns;
    private bool _over;

    public NodesPage(AppContext app) : base(app)
    {
        _model = new(app.Store);
        _scopes = new(app.Store, _model, scope =>
        {
            _model.Scope = scope;
            _search.Text = "";
            Begin();
        }, ScopeMenu);
        _tiles = new(() => new NodeTile(app.Store, _model), tag => tag, tiles: true, news: NewRows.First);
        void Over(bool over)
        {
            _over = over;
            Hold();
        }
        _tiles.PointerEntered += (_, _) => Over(true);
        _tiles.PointerExited += (_, _) => Over(false);
        _tiles.Turned += Hold;
        _tiles.Clicked += Pick;
        _tiles.View.RightTapped += (_, e) =>
        {
            if (_tiles.ItemOf(e.OriginalSource) is { } tag) Menu(tag).ShowAt(_tiles.View, new FlyoutShowOptions { Position = e.GetPosition(_tiles.View) });
        };
        _tiles.View.ContextRequested += (_, e) =>
        {
            // The menu key: the pointer's own request is handled above, where it knows the place.
            if (e.TryGetPosition(_tiles.View, out Windows.Foundation.Point _) || _tiles.ItemOf(e.OriginalSource) is not { } tag) return;
            e.Handled = true;
            Menu(tag).ShowAt((FrameworkElement)e.OriginalSource);
        };
        _tiles.SizeChanged += (_, _) => Measure();
        _search.Changed += text =>
        {
            _model.Search = text;
            Begin();
        };
        // Tests, selections and imports are about the configuration in use.
        _test = Build.Quiet(Build.Row(6, Symbol.Speed.View(14, Theme.T2), _testLabel), () => _ = _model.Test(), 9);
        _options = Build.IconButton(Symbol.Sort, L.Get("SortAndDisplay"), null, 14);
        _options.Click += (_, _) => Options().ShowAt(_options);
        _update = Build.Quiet(Build.Row(6, Symbol.Refresh.View(12, Theme.T2), Build.Text(L.Get("UpdateAction"), 12.5)), () =>
        {
            _ = _model.Update(_model.Scope);
        }, 9);
        foreach (var button in new[] { _test, _update })
        {
            button.Margin = new(0);
            button.Height = 32;
        }
        var add = Build.IconButton(Symbol.Add, L.Get("Add"), null, 13);
        add.Click += (_, _) => Adding().ShowAt(add, new FlyoutShowOptions { Placement = FlyoutPlacementMode.BottomEdgeAlignedRight });
        var bar = Store.Runs ? Build.Row(2, _search, _options, Build.Divider(), _test, _update, Build.Divider(), add) : Build.Row(2, _search, _options, Build.Divider(), _update, add);
        bar.VerticalAlignment = VerticalAlignment.Center;
        // The line under the title has the whole width: beside the buttons what is left of a plan would be cut.
        _title.VerticalAlignment = VerticalAlignment.Center;
        _head = Build.Rows("auto,auto", 1, Build.Columns("*,auto", 12, _title, bar), _caption);
        _head.Margin = new(6, 0, 6, 10);
        var right = Build.Rows("auto,*", 0, _head, new Grid { Children = { _tiles, _empty.Align(HorizontalAlignment.Center) } });
        ColumnDefinitions.Add(_side);
        ColumnDefinitions.Add(new());
        ColumnSpacing = 14;
        Padding = new(14, 14, 14, 0);
        Children.Add(_scopes);
        Children.Add(right.At(column: 1));
        SizeChanged += (_, e) => _side.Width = new(Math.Clamp(Math.Round(e.NewSize.Width * 0.235), 160, 212));
    }

    protected override void Open(object? target)
    {
        if (target is string name) Reveal(name);
        else if (target is NodeScope scope) _model.Scope = scope;
        _model.Changed += Fill;
        Store.Changed += Fill;
        Store.LatencyChanged += Latency;
        _model.Open();
        Fill();
        if (target is not string tag) return;
        _tiles.Follow(false);
        _tiles.Reveal(tag);
        // Among the first it moved nothing, once it is laid out.
        DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, _tiles.Settle);
    }

    protected override void Close()
    {
        _model.Changed -= Fill;
        Store.Changed -= Fill;
        Store.LatencyChanged -= Latency;
        _model.Close();
    }

    protected override void Age() => Fill();

    public override object? Spot => _model.Scope;

    public override void Find() => _search.Take();

    /// <summary>A group opens itself; a node, the first group that has it.</summary>
    private void Reveal(string name)
    {
        _model.Scope = _model.Groups.Contains(name) ? new NodeScope.Group(name)
            : _model.Sources.Contains(name) ? new NodeScope.Source(name)
            : _model.Groups.FirstOrDefault(g => Store.Members(g).Contains(name)) is { } group ? new NodeScope.Group(group) : new NodeScope.All();
    }

    /// <summary>The nodes keep their order while the pointer is over them or the user scrolled down.</summary>
    private void Hold()
    {
        bool held = _over || !_tiles.Following;
        if (_model.Held == held) return;
        _model.Held = held;
        if (!held && _model.Order == NodeOrder.Latency) Fill();
    }

    /// <summary>Shows other nodes than before, or in another order, from the first.</summary>
    private void Begin()
    {
        _model.Held = false;
        Fill();
        _tiles.ToStart();
        Hold();
    }

    private void Latency()
    {
        if (_model.Order == NodeOrder.Latency) Fill();
        _tiles.Refresh();
        _scopes.Update();
        Test();
    }

    private void Fill()
    {
        Stand(_model.Ready);
        var scope = _model.Scope;
        var shown = _model.Shown;
        int total = _model.Members.Count;
        string count = shown.Count == total ? L.F("ItemCount", total) : L.F("SelectedCount", shown.Count, total);
        (_title.Text, _caption.Text) = scope switch
        {
            NodeScope.Group g => (Nodes.GroupLabel(g.Tag), Words.Join(Store.TypeLabel(g.Tag), count, _model.AutoState(g.Tag))),
            NodeScope.Source s => (s.Tag, Source(s, count)),
            NodeScope.Provider => (_model.Provider?.Name ?? "", Source(scope, count)),
            _ => (L.Get("AllNodes"), count),
        };
        _title.Tip(scope is NodeScope.Group { Tag: var tag } && tag != _title.Text ? tag : null);
        _update.Visibility = _model.SourceIn(scope) is { IsLocal: false } ? Visibility.Visible : Visibility.Collapsed;
        _update.IsEnabled = !_model.IsUpdating(scope);
        _scopes.Update();
        _tiles.Show(shown, still: _over);
        _tiles.Refresh();
        _empty.Text = shown.Count > 0 ? "" : total > 0 ? L.Get("NoMatchingNodes") : scope is NodeScope.All ? L.Get("NoNodes") : L.Get("NoMembers");
        Test();
    }

    private string Source(NodeScope scope, string count) => _model.SourceIn(scope) is not { } s ? count
        : Words.Join(count, _model.IsUpdating(scope) ? Words.Updating : s.Failure ?? s.Updated(Clock.Now), ProviderPlan.Text(s.Status.Userinfo));

    private void Test()
    {
        int shown = _model.Shown.Count;
        _testLabel.Text = _model.Search.Trim().Length > 0 ? L.F("TestCount", shown) : L.Get("TestAction");
        _test.IsEnabled = shown > 0 && !Store.IsTestingAny;
        AutomationProperties.SetName(_test, _testLabel.Text);
    }

    private void Measure()
    {
        // Whole columns that fill the width.
        double width = _tiles.ActualWidth - 12;
        if (width <= 0 || _tiles.View.ItemsPanelRoot is not ItemsWrapGrid panel) return;
        _columns = Math.Max(1, (int)(width / 176));
        panel.ItemWidth = Math.Floor(width / _columns);
        panel.ItemHeight = _model.ShowProtocol ? 64 : 46;
        panel.Margin = new(0, 0, 0, 16);
    }

    protected override Windows.Foundation.Size ArrangeOverride(Windows.Foundation.Size size)
    {
        var arranged = base.ArrangeOverride(size);
        if (_columns == 0) DispatcherQueue.TryEnqueue(Measure);
        return arranged;
    }

    private void Pick(string tag)
    {
        if (!Store.Runs) Edit(tag);
        else if (_model.ChoiceOf(tag) is { } group) _ = Store.Select(group, tag);
        else new Flyout { Content = Build.Text(_model.Unchosen(tag), 13), Placement = FlyoutPlacementMode.Bottom }.ShowAt(_tiles.Place(tag) ?? _tiles);
    }

    private void Edit(string tag)
    {
        if (!Store.Editable(tag) || Store.Summary.Find(tag) is not { Builtin: false, Role: not Role.Endpoint } own) return;
        if (own.Role == Role.Group) GroupDialog.Edit(this, Store, tag); else NodeDialog.Edit(this, Store, tag);
    }

    private MenuFlyout Options()
    {
        var menu = new MenuFlyout { Placement = FlyoutPlacementMode.BottomEdgeAlignedRight };
        foreach (var order in Enum.GetValues<NodeOrder>().Where(o => Store.Runs || o != NodeOrder.Latency))
        {
            var item = new RadioMenuFlyoutItem { Text = Nodes.Label(order), GroupName = "order", IsChecked = order == _model.Order };
            item.Click += (_, _) =>
            {
                _model.Order = order;
                Begin();
            };
            menu.Items.Add(item);
        }
        menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(Build.Toggle(L.Get("ShowProtocol"), _model.ShowProtocol, on =>
        {
            _model.ShowProtocol = on;
            Measure();
            _tiles.Refresh();
        }));
        return menu;
    }

    private MenuFlyout Adding()
    {
        var menu = new MenuFlyout();
        menu.Items.Add(Build.Item(Words.Node + "…", () => NodeDialog.Add(this, Store, _model.Scope is NodeScope.Group g ? g.Tag : null), Signs.Node));
        // Of a followed configuration the groups are the other device's.
        if (!Store.Followed) menu.Items.Add(Build.Item(L.Get("Group"), () => GroupDialog.Add(this, Store), Signs.Group));
        menu.Items.Add(Build.Item(Words.Subscription + "…", AddNodes, Signs.Subscription));
        if (!Store.Runs) return menu;
        menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(Build.Item(L.Get("ImportDialog"), () => App.Go(PageKind.Config, "import"), Symbol.Import));
        return menu;
    }

    /// <summary>Takes nodes from an address, text or a file into the configuration shown. With none there yet it is the import that brings the first.</summary>
    private async void AddNodes()
    {
        if (Store.Config?.File is not { Path: not null } file)
        {
            App.Go(PageKind.Config, ConfigPage.ImportTarget);
            return;
        }
        if (!EditorDialog.CanOpen(this)) return;
        var dialog = new ImportDialog(App, Store, null, Store.Profile ?? file.Profile ?? ImportPlan.First) { XamlRoot = XamlRoot, RequestedTheme = ActualTheme };
        await dialog.ShowAsync();
        if (!dialog.Kept) return;
        _model.Show(dialog.Model);
        Fill();
        if (dialog.Model.Said is { } said) App.Say(said, null, null);
    }

    /// <summary>What can be done with a group or a subscription as a whole.</summary>
    private MenuFlyout ScopeMenu(NodeScope scope)
    {
        var menu = new MenuFlyout();
        if (scope is not NodeScope.Group) menu.Items.Add(Build.Item(L.Get("UpdateAction"), () => _ = _model.Update(scope), Symbol.Refresh, _model.SourceIn(scope) is { IsLocal: false } && !_model.IsUpdating(scope)));
        // The provider of the whole is no part to test or to change by itself.
        if (scope is NodeScope.Provider) return menu;
        string tag = scope is NodeScope.Group g ? g.Tag : ((NodeScope.Source)scope).Tag;
        bool source = scope is NodeScope.Source;
        if (Store.Runs) menu.Items.Add(Build.Item(L.Get("TestAction"), () => _ = Store.Test(tag), Symbol.Speed, !Store.IsTestingAny));
        if (source ? !Store.Editable(tag) : Store.Followed) return menu;
        if (menu.Items.Count > 0) menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(Build.Item(L.Get("EditDialog"), () => { if (source) SourceDialog.Edit(this, Store, tag, _model.Source(tag)?.Status.UpdateIntervalMs); else GroupDialog.Edit(this, Store, tag); }, Symbol.Edit));
        menu.Items.Add(Build.Item(L.Get("DeleteDialog"), () => _ = ChangeDialog.Remove(this, Store, source ? "subscriptions" : "groups", tag), Symbol.Delete));
        return menu;
    }

    private MenuFlyout Menu(string tag)
    {
        var menu = new MenuFlyout();
        foreach (string group in _model.Groups.Where(g => Store.Runs && Store.IsManual(g) && Store.Selected(g) != tag && Store.Members(g).Contains(tag)))
        {
            var into = new MenuFlyoutSubItem { Text = L.F("UseFor", Nodes.GroupLabel(group)) };
            into.Items.Add(Build.Item(L.Get("KeepExistingConnections"), () => _ = Store.Select(group, tag, ConnectionPolicy.Preserve)));
            into.Items.Add(Build.Item(L.Get("SwitchAfterExistingConnectionsEnd"), () => _ = Store.Select(group, tag, ConnectionPolicy.Drain)));
            into.Items.Add(Build.Item(L.Get("CloseExistingConnections"), () => _ = Store.Select(group, tag, ConnectionPolicy.Disconnect)));
            menu.Items.Add(into);
        }
        if (menu.Items.Count > 0) menu.Items.Add(new MenuFlyoutSeparator());
        if (Store.Runs && Store.Summary.Find(tag)?.Role != Role.Block) menu.Items.Add(Build.Item(L.Get("TestAction"), () => _ = Store.Test(tag), Symbol.Speed, !Store.IsTesting(tag)));
        menu.Items.Add(Build.Item(L.Get("CopyName"), () => Build.Copy(tag), Symbol.Copy));
        if (Store.Summary.Find(tag) is not { Builtin: false } own || !Store.Runs && own.Role == Role.Endpoint) return menu;
        menu.Items.Add(new MenuFlyoutSeparator());
        if (own.Role == Role.Endpoint)
        {
            menu.Items.Add(Build.Item(L.Get("EditDialog"), () => EndpointDialog.Edit(this, App, tag), Symbol.Edit));
            return menu;
        }
        bool many = own.Role == Role.Group;
        if (!Store.Editable(tag))
        {
            if (many) menu.Items.RemoveAt(menu.Items.Count - 1);
            else menu.Items.Add(Build.Item(L.Get("AddUsingThisAsATemplate"), () => NodeDialog.Add(this, Store, null, tag)));
            return menu;
        }
        menu.Items.Add(Build.Item(L.Get("EditDialog"), () => Edit(tag), Symbol.Edit));
        if (!many) menu.Items.Add(Build.Item(L.Get("AddUsingThisAsATemplate"), () => NodeDialog.Add(this, Store, null, tag)));
        menu.Items.Add(Build.Item(L.Get("DeleteDialog"), () => _ = ChangeDialog.Remove(this, Store, many ? "groups" : "nodes", tag), Symbol.Delete));
        return menu;
    }
}

/// <summary>A node as a tile: its name, what it speaks and how fast it answers.</summary>
public sealed partial class NodeTile : Grid, IRow<string>
{
    private readonly KernelStore _store;
    private readonly NodesModel _model;
    private readonly TextBlock _name = Build.Text("", 13), _subtitle = Build.Text("", 11.5, Theme.Caption), _way = Build.Text("", 10, Theme.AccentText, Build.Medium);
    // Beside the name when there is no second line.
    private readonly LatencyButton _latency, _beside;
    private readonly FrameworkElement _check = new FontIcon { Glyph = "\uE73E", FontSize = 11, Foreground = Theme.AccentText.Brush, FontWeight = Build.Semibold };
    private readonly Border _plate = new() { Style = Build.Style("Tile") }, _caution = Build.Mark(Symbol.Unlock, 11, Theme.Caption);
    private readonly Grid _second;

    public NodeTile(KernelStore store, NodesModel model)
    {
        (_store, _model) = (store, model);
        (_latency, _beside) = (new(store), new(store));
        var first = Build.Columns("*,auto,auto,auto", 5, _name, _way, _beside, _check);
        _second = Build.Columns("auto,*,auto", 0, _caution.Margin(0, 0, 5, 0), _subtitle, _latency);
        var body = Build.Column(3, first, _second);
        body.VerticalAlignment = VerticalAlignment.Center;
        body.Margin = new(11, 0, 11, 1);
        _plate.Child = body;
        Children.Add(_plate);
    }

    public void Show(string tag)
    {
        string? group = _model.Group ?? _model.ChoiceOf(tag);
        string? udp = group is null || _store.Group(group) is not { Manual: false, Udp: { } u, Tcp: var t } || u == t ? null : u;
        bool chosen = group is not null && _store.Selected(group) == tag, on = chosen || udp == tag;
        string? source = _model.SourceOf(tag);
        _name.Text = _model.Label(tag);
        _name.FontWeight = on ? Build.Semibold : Microsoft.UI.Text.FontWeights.Normal;
        _way.Text = udp == tag ? "UDP" : chosen && udp is not null ? "TCP" : "";
        _check.Visibility = on ? Visibility.Visible : Visibility.Collapsed;
        _subtitle.Text = Words.Join(_model.Subtitle(tag), _model.Scope is NodeScope.All ? source : null);
        string? caution = _model.Caution(tag);
        _caution.Tip(caution).Visibility = caution is null ? Visibility.Collapsed : Visibility.Visible;
        bool probe = _store.Runs && _store.Summary.Find(tag)?.Role != Role.Block;
        bool two = _model.ShowProtocol;
        (two ? _latency : _beside).Show(tag, probe);
        _second.Visibility = two ? Visibility.Visible : Visibility.Collapsed;
        (two ? _beside : _latency).Visibility = Visibility.Collapsed;
        _plate.Style = Build.Style(on ? "ChosenTile" : "Tile");
        AutomationProperties.SetName(this, string.Join(L.Get("Comma"), new[] { _name.Text, _subtitle.Text, caution ?? "", _way.Text, probe ? Rivulet.Latency.Short(_store.Latency(tag)) : "", on ? L.Get("InUseStatus") : "" }.Where(s => s.Length > 0)));
    }
}

/// <summary>The latency on a tile, which tests that one node; the rest of the tile chooses it.</summary>
public sealed partial class LatencyButton : Button
{
    private const double Least = 28;

    private readonly KernelStore _store;
    private readonly LatencyLabel _label = new();
    private string? _tag;

    public LatencyButton(KernelStore store)
    {
        _store = store;
        (Content, Style) = (_label, Build.Style("QuietButton"));
        // What lights up reaches past the figure, which keeps its place at the tile's end.
        (MinWidth, MinHeight, Padding, Margin) = (Least, 22, new(5, 0, 5, 0), new(1, -3, -5, -3));
        (HorizontalAlignment, VerticalAlignment, HorizontalContentAlignment) = (HorizontalAlignment.Right, VerticalAlignment.Center, HorizontalAlignment.Right);
        Click += (_, _) =>
        {
            if (_tag is { } tag && !_store.IsTesting(tag)) _ = _store.Test(tag);
        };
    }

    /// <param name="any">There is something to test: not where traffic is dropped, nor in a configuration that is not in use.</param>
    public void Show(string tag, bool any)
    {
        _tag = tag;
        Visibility = any ? Visibility.Visible : Visibility.Collapsed;
        if (!any) return;
        var result = _store.Latency(tag);
        bool testing = _store.IsTesting(tag);
        // The ring is narrower than a figure: a second click still belongs here, not to the tile.
        MinWidth = testing ? Math.Max(Least, ActualWidth) : Least;
        _label.Show(result, testing);
        // Stopped, the last figure only stands there, and a click is one on the tile.
        IsHitTestVisible = IsTabStop = _store.State == RunState.Running;
        string said = testing ? L.Get("Testing") : Latency.Short(result);
        if (ToolTipService.GetToolTip(this) as string is var tip && L.F("TestSeparately", said) is var now && tip != now) ToolTipService.SetToolTip(this, now);
        this.Named(L.F("TestNodeWithResult", tag, said));
    }
}

/// <summary>`86 ms` in its color, a failure in a word, or a ring while the test runs.</summary>
public sealed partial class LatencyLabel : Grid
{
    private readonly TextBlock _text = Build.Text("", 12).Whole();
    private ProgressRing? _ring;

    public LatencyLabel()
    {
        VerticalAlignment = VerticalAlignment.Center;
        HorizontalAlignment = HorizontalAlignment.Right;
        Children.Add(_text);
    }

    private static readonly Tint Fast = Theme.Ok.Mix(Theme.T1, 0.34, 0.2), Usable = Theme.Reject.Mix(Theme.T1, 0.34, 0.12), Slow = Theme.Danger.Mix(Theme.T1, 0.34, 0.12);

    public void Show(LatencyResult? result, bool testing, bool any = true)
    {
        if (testing && _ring is null) Children.Add(_ring = new() { Width = 13, Height = 13, MinWidth = 0, MinHeight = 0 });
        if (_ring is not null)
        {
            _ring.IsActive = testing;
            _ring.Visibility = testing ? Visibility.Visible : Visibility.Collapsed;
        }
        _text.Visibility = testing ? Visibility.Collapsed : Visibility.Visible;
        var tint = Latency.Tone(result) switch { LatencyTone.Fast => Fast, LatencyTone.Usable => Usable, LatencyTone.Slow => Slow, _ => Theme.Faint };
        _text.Foreground = tint.Brush;
        string text = any ? Latency.Short(result) : "";
        if (result is { Error: null }) Build.Figure(_text, text, 10.5, tint, "\u2009");
        else _text.Text = text;
    }
}

/// <summary>Everything, the groups and the subscriptions, each with what it uses now.</summary>
public sealed partial class ScopeList : Grid
{
    private sealed class Entry
    {
        public TextBlock Title { get; } = Build.Text();
        public TextBlock Count { get; } = Build.Text("", 12, Theme.T3);
        public TextBlock Detail { get; } = Build.Text("", 12, Theme.T3);
        public LatencyLabel Latency { get; } = new();
        public Grid Second { get; }
        public StackPanel View { get; }

        public Entry()
        {
            Second = Build.Columns("*,auto", 6, Detail, Latency);
            View = Build.Column(2, Build.Columns("*,auto", 6, Title, Count), Second);
            View.VerticalAlignment = VerticalAlignment.Center;
        }
    }

    private readonly KernelStore _store;
    private readonly NodesModel _model;
    private readonly SideList<NodeScope> _list = new(new NodeScope.All());
    private readonly Func<NodeScope, MenuFlyout> _menu;
    private readonly Dictionary<NodeScope, Entry> _entries = [];
    private List<object> _shown = [];

    /// <param name="menu">Fills the menu of a group or a subscription.</param>
    public ScopeList(KernelStore store, NodesModel model, Action<NodeScope> pick, Func<NodeScope, MenuFlyout> menu)
    {
        (_store, _model, _menu) = (store, model, menu);
        _list.Picked += pick;
        Children.Add(_list);
    }

    public void Update()
    {
        List<object> wanted = [new NodeScope.All()];
        if (_model.Groups.Count > 0) wanted.Add(L.Get("Groups"));
        wanted.AddRange(_model.Groups.Select(g => new NodeScope.Group(g)));
        if (_model.Provider is not null || _model.Sources.Count > 0) wanted.Add(L.Get("Subscriptions"));
        if (_model.Provider is not null) wanted.Add(new NodeScope.Provider());
        wanted.AddRange(_model.Sources.Select(s => new NodeScope.Source(s)));
        _list.Value = _model.Scope;
        if (!wanted.SequenceEqual(_shown))
        {
            _shown = wanted;
            _list.Lay(() =>
            {
                foreach (var item in wanted)
                {
                    if (item is not NodeScope scope) _list.Heading((string)item);
                    else _list.Add(scope, Of(scope).View, scope is NodeScope.All ? null : () => _menu(scope));
                }
            });
        }
        foreach (var scope in wanted.OfType<NodeScope>()) Show(scope, Of(scope));
    }

    private Entry Of(NodeScope scope) => _entries.TryGetValue(scope, out var known) ? known : _entries[scope] = new();

    private void Show(NodeScope scope, Entry entry)
    {
        (string title, string? detail, int count, LatencyResult? latency) = scope switch
        {
            NodeScope.Group g => (Nodes.GroupLabel(g.Tag), _store.Runs ? Using(g.Tag) : null, _store.Members(g.Tag).Count, _store.Selected(g.Tag) is { } m ? _store.Latency(m) : null),
            NodeScope.Source s => (s.Tag, Source(), _store.Members(s.Tag).Count, null),
            NodeScope.Provider => (_model.Provider?.Name ?? "", Source(), _model.ProviderNodes.Count, null),
            _ => (L.Get("AllNodes"), (string?)null, _model.All.Count, null),
        };
        string? Source() => _model.IsUpdating(scope) ? Words.Updating : _model.SourceIn(scope)?.Caption(Clock.Now);
        entry.Title.Text = title;
        entry.Count.Text = count.ToString();
        entry.Detail.Text = detail ?? "";
        entry.Detail.Foreground = (_model.SourceIn(scope) is { Failed: true } ? Theme.Warning : Theme.T3).Brush;
        entry.Second.Visibility = detail is null ? Visibility.Collapsed : Visibility.Visible;
        entry.View.Margin = detail is null ? new() : new(0, 7, 0, 7);
        entry.Latency.Show(latency, false, latency is not null);
        _list.Call(scope, string.Join(L.Get("Comma"), new[] { title, detail, L.F("ItemCount", count) }.Where(s => !string.IsNullOrEmpty(s))));
    }

    private string Using(string group)
    {
        if (_store.Selected(group) is not { } member) return "—";
        string name = _model.Label(member);
        return _store.Group(group) is { Manual: false, Udp: { } udp } && udp != member ? $"{name} · UDP {_model.Label(udp)}" : name;
    }
}
