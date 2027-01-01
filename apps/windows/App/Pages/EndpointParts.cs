using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;

namespace Rivulet.App;

/// <summary>The top of an endpoint's page: its state, its name and address, and what can be done with it.</summary>
public sealed partial class EndpointHeading : Grid
{
    private readonly Border _dot = new() { Width = 10, Height = 10, CornerRadius = new(5), HorizontalAlignment = HorizontalAlignment.Right, VerticalAlignment = VerticalAlignment.Bottom };
    private readonly TextBlock _name = Build.Text("", 19, null, Build.Semibold), _address = Build.Text("", 12.5, Theme.Caption), _more = Build.Text("", 12.5, Theme.Caption), _error = Build.Wrapping("", 12.5, Theme.Danger);
    private readonly Button _copy;

    /// <param name="aside">Stands behind the address.</param>
    /// <param name="actions">Stands on the right, before the settings.</param>
    public EndpointHeading(Symbol symbol, FrameworkElement? aside, FrameworkElement actions, Action edit)
    {
        var icon = new Grid { Width = 46, Height = 42, Children = { symbol.View(32, Theme.AccentText).Align(HorizontalAlignment.Center), _dot } };
        _copy = Build.Copyable(_address);
        _error.IsTextSelectionEnabled = true;
        _error.MaxLines = 2;
        var under = Build.Row(8, _copy.Margin(0, 0, 0, 0), _more);
        if (aside is not null) under.Children.Add(aside);
        var titles = Build.Column(4, _name, under);
        titles.VerticalAlignment = VerticalAlignment.Center;
        var gear = Build.IconButton(Signs.Settings, L.Get("EndpointSettings"), edit, 15, 34);
        Children.Add(Build.Column(8, Build.Columns("auto,*,auto,auto", 14, icon, titles, actions, gear), _error));
        Margin = new(4, 0, 4, 0);
    }

    public void Show(string name, Tint state, string? address, string? more, string? error, string? detail = null)
    {
        _name.Text = name;
        _dot.Background = state.Brush;
        _address.Text = address ?? "";
        _copy.Visibility = address is null ? Visibility.Collapsed : Visibility.Visible;
        _more.Text = more ?? "";
        _more.Visibility = more is null ? Visibility.Collapsed : Visibility.Visible;
        _error.Text = error ?? "";
        ToolTipService.SetToolTip(_error, detail == error ? null : detail);
        _error.Visibility = error is null ? Visibility.Collapsed : Visibility.Visible;
    }
}

/// <summary>The peers of an endpoint: a scope, a search, the list, and the chosen one beside it.</summary>
public sealed partial class PeerList<T> : Grid where T : class
{
    /// <summary>The width a row has, for the parts it can show.</summary>
    public sealed class Room
    {
        public double Width { get; set; }
    }

    private readonly Segments<PeerScope> _tabs;
    private readonly Button _menu;
    private readonly TextBlock _menuLabel = Build.Text("", 12.5);
    private readonly SearchBox _search;
    private readonly double _searchWidth;
    private readonly Rows<T> _rows;
    private readonly Func<T, string> _key;
    private readonly IReadOnlyList<PeerScope> _scopes;
    private readonly TextBlock _empty = Build.Text("", 13, Theme.Caption);
    private readonly Button _clear;
    private readonly ColumnDefinition _side = new() { Width = new(0) };
    private readonly Border _panel;
    private readonly ScrollViewer _inspector = new() { Padding = new(18, 16, 18, 18) };
    private readonly Room _room;
    private readonly string _kind;
    private IReadOnlyDictionary<PeerScope, int> _counts = new Dictionary<PeerScope, int>();
    private string? _selected;
    private PeerScope _scope;

    public event Action? Changed;
    /// <summary>Whether something besides the scope and the search leaves peers out.</summary>
    public bool Filtered { private get; set; }
    public event Action? Cleared;

    public PeerScope Scope
    {
        get => _scope;
        set
        {
            _scope = value;
            _tabs.Value = value;
            Label();
        }
    }

    public string Search
    {
        get => _search.Text.Trim();
        set => _search.Text = value;
    }

    /// <summary>The chosen peer, by key.</summary>
    public string? Selected
    {
        get => _selected;
        set
        {
            _selected = value;
            _rows.Select(value);
            Arrange();
        }
    }

    public PeerList(string kind, IReadOnlyList<PeerScope> scopes, Func<Room, IRow<T>> row, Func<T, string> key, FrameworkElement inspector, FrameworkElement? filter, Func<T, MenuFlyout> menu)
    {
        (_kind, _scopes, _key, _room) = (kind, scopes, key, new());
        _tabs = new(L.Get("Filter"), scopes.Select(s => (s, TailnetText.Scope(s))), PeerScope.All);
        _tabs.Picked += Pick;
        _menu = Build.Quiet(Build.Row(6, _menuLabel, Symbol.Expand.View(9, Theme.T2)), null, 11);
        _menu.Height = 34;
        _menu.HorizontalAlignment = HorizontalAlignment.Left;
        _menu.Margin = new(0);
        _menu.Click += (_, _) => Choices().ShowAt(_menu);
        _search = new(L.F("SearchItems", kind), L.Language == "ru" ? 196 : 170);
        _searchWidth = _search.Width;
        _search.Changed += _ => Changed?.Invoke();
        var tools = Build.Row(2, _search);
        if (filter is not null) tools.Children.Add(filter);
        var bar = Build.Columns("*,auto", 10, new Grid { Children = { _tabs, _menu } }, tools);
        _rows = new(() => row(_room), key, selection: ListViewSelectionMode.Single);
        _rows.Selected += () =>
        {
            _selected = _rows.Current is { } current ? key(current) : null;
            Arrange();
            Changed?.Invoke();
        };
        _rows.View.RightTapped += (_, e) =>
        {
            if (_rows.ItemOf(e.OriginalSource) is { } item) menu(item).ShowAt(_rows.View, new FlyoutShowOptions { Position = e.GetPosition(_rows.View) });
        };
        _rows.View.ContextRequested += (_, e) =>
        {
            if (e.TryGetPosition(_rows.View, out Windows.Foundation.Point _) || _rows.ItemOf(e.OriginalSource) is not { } item) return;
            e.Handled = true;
            menu(item).ShowAt((FrameworkElement)e.OriginalSource);
        };
        _clear = Build.Link(L.Get("ClearFilter"), () =>
        {
            Scope = PeerScope.All;
            Search = "";
            Cleared?.Invoke();
            Changed?.Invoke();
        });
        _clear.HorizontalAlignment = HorizontalAlignment.Center;
        var list = new Border
        {
            Style = Build.Style("Card"), Padding = new(2, 4, 2, 4),
            Child = new Grid { Children = { _rows, Build.Column(8, _empty, _clear).Align(HorizontalAlignment.Center) } },
        };
        _inspector.Content = inspector;
        _panel = Build.Card(_inspector);
        ColumnDefinitions.Add(new());
        ColumnDefinitions.Add(_side);
        Children.Add(Build.Rows("auto,*", 12, bar, list));
        Children.Add(_panel.At(column: 1));
        SizeChanged += (_, _) => Arrange();
    }

    /// <summary>Up to the list's rows: Esc in the inspector, or its close button.</summary>
    public void CloseInspector()
    {
        Selected = null;
        Changed?.Invoke();
    }

    public void Find() => _search.Take();
    public void Reveal(string key) => _rows.Reveal(key);

    private void Pick(PeerScope scope)
    {
        Scope = scope;
        Changed?.Invoke();
    }

    private MenuFlyout Choices()
    {
        var menu = new MenuFlyout();
        foreach (var scope in _scopes)
        {
            var item = new RadioMenuFlyoutItem { Text = Titled(scope), GroupName = "scope", IsChecked = scope == _scope };
            item.Click += (_, _) => Pick(scope);
            menu.Items.Add(item);
        }
        return menu;
    }

    private string Titled(PeerScope scope) => $"{TailnetText.Scope(scope)} {_counts.GetValueOrDefault(scope)}";
    private void Label() => _menuLabel.Text = Titled(_scope);

    public void Show(PeerDirectory<T> directory, int total)
    {
        _counts = directory.Counts;
        foreach (var scope in _scopes) _tabs.SetLabel(scope, Titled(scope));
        Label();
        _rows.Show(directory.Rows);
        _rows.Refresh();
        if (_selected is not null && directory.Rows.All(r => _key(r) != _selected)) Selected = null;
        else if (_selected is not null && _rows.Current is null) _rows.Select(_selected);
        bool none = directory.Rows.Count == 0;
        _empty.Text = !none ? "" : total == 0 ? L.F("NoEntriesYet", _kind) : L.F("NoMatchingItems", _kind);
        _clear.Visibility = none && total > 0 && (_scope != PeerScope.All || Search.Length > 0 || Filtered) ? Visibility.Visible : Visibility.Collapsed;
    }

    private void Arrange()
    {
        double width = ActualWidth;
        bool inspecting = _selected is not null;
        double side = inspecting ? Math.Clamp(width * 0.41, 292, 380) : 0;
        _side.Width = new(side);
        ColumnSpacing = inspecting ? 12 : 0;
        _panel.Visibility = inspecting ? Visibility.Visible : Visibility.Collapsed;
        double room = width - side - (inspecting ? 12 : 0);
        bool narrow = room < _scopes.Count * (L.Language == "ru" ? 98 : 66) + 80 + _searchWidth;
        _tabs.Visibility = narrow ? Visibility.Collapsed : Visibility.Visible;
        _menu.Visibility = narrow ? Visibility.Visible : Visibility.Collapsed;
        _search.Width = room < 360 ? 118 : _searchWidth;
        if (_room.Width == room) return;
        _room.Width = room;
        _rows.Refresh();
    }
}

/// <summary>`↓ 12.8 MB  ↑ 3.60 MB`, each in its place.</summary>
public sealed partial class PeerTraffic : StackPanel
{
    private readonly TextBlock _down = Build.Text("", 12, Theme.T2), _up = Build.Text("", 12, Theme.T2);

    public PeerTraffic(double column = 84)
    {
        Orientation = Orientation.Horizontal;
        Spacing = 8;
        VerticalAlignment = VerticalAlignment.Center;
        foreach (var (symbol, tint, text) in new[] { (Symbol.Down, Theme.DownText, _down), (Symbol.Up, Theme.UpText, _up) })
        {
            var part = Build.Row(4, symbol.View(10, tint), text);
            part.HorizontalAlignment = HorizontalAlignment.Right;
            Children.Add(new Grid { MinWidth = column, Children = { part } });
        }
    }

    public void Show(ulong? received, ulong? sent)
    {
        _down.Text = received is { } r ? Format.Bytes(r) : "—";
        _up.Text = sent is { } s ? Format.Bytes(s) : "—";
        AutomationProperties.SetName(this, L.F("MetricPair", Words.Download, _down.Text, Words.Upload, _up.Text));
    }
}
