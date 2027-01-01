using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>The pages, what the user works with first, then the network endpoints, the settings at the bottom; and the page beside them.</summary>
public sealed partial class Sidebar : Grid
{
    /// <summary>What it is wide with only the icons.</summary>
    public const double Rail = 48;

    private sealed record Entry(PageKind Page, string? Endpoint, NavigationViewItem Item, TextBlock Badge, FrameworkElement Warning);

    private readonly NavigationView _view = new()
    {
        PaneDisplayMode = NavigationViewPaneDisplayMode.Left, IsBackButtonVisible = NavigationViewBackButtonVisible.Collapsed, IsPaneToggleButtonVisible = false,
        IsSettingsVisible = false, IsTitleBarAutoPaddingEnabled = false, CompactPaneLength = Rail,
    };
    private readonly List<Entry> _entries = [];
    private readonly EndpointsModel _endpoints;
    private bool _open = true;
    private readonly NavigationViewItem _add = new() { Content = L.Get("Add"), Icon = Symbol.Add.Icon(), SelectsOnInvoked = false };

    /// <summary>A page was chosen, with the endpoint it should show.</summary>
    public event Action<PageKind, string?>? Picked;
    /// <summary>An endpoint is to be added.</summary>
    public event Action<EndpointAddition>? Adding;
    public event Action<Component>? Removing;

    public Sidebar(EndpointsModel endpoints, Lifetime life, UIElement page)
    {
        _endpoints = endpoints;
        _view.Content = page;
        // The window lays the page's ground, up to its own top.
        _view.Resources["NavigationViewContentBackground"] = Theme.T1.Fade(0).Brush;
        _view.Resources["NavigationViewContentGridBorderThickness"] = new Thickness(0);
        Children.Add(_view);
        Group([PageKind.Home, PageKind.Nodes, PageKind.Rules, PageKind.Config], 0);
        Group([PageKind.Insight, PageKind.Logs], 12);
        _view.MenuItems.Add(new NavigationViewItemHeader { Content = L.Get("NetworkEndpoints") });
        _view.MenuItems.Add(_add);
        ToolTipService.SetToolTip(_add, Words.Text(TextTable.Message, "endpoint_add"));
        AutomationProperties.SetName(_add, Words.Text(TextTable.Message, "endpoint_add"));
        if (Pages.Ready(PageKind.Settings)) _view.FooterMenuItems.Add(Make(PageKind.Settings, Pages.Title(PageKind.Settings)).Item);
        _view.ItemInvoked += (_, e) =>
        {
            // The view is still in the click, which would close a menu opened now.
            if (e.InvokedItemContainer == _add) DispatcherQueue.TryEnqueue(Add);
            else if (_entries.Find(x => x.Item == e.InvokedItemContainer) is { } entry) Picked?.Invoke(entry.Page, entry.Endpoint);
        };
        _view.Loaded += (_, _) => _view.IsPaneOpen = _open;
        life.Hears(Fill, on => endpoints.Changed += on, on => endpoints.Changed -= on);
        Fill();
    }

    /// <param name="width">How wide it is open.</param>
    public void Arrange(double width, bool open)
    {
        _view.OpenPaneLength = width;
        _open = open;
        // Closed before it is laid out, the view shows no icons either.
        if (_view.IsLoaded) _view.IsPaneOpen = open;
    }

    private void Add()
    {
        var menu = new MenuFlyout { Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.BottomEdgeAlignedLeft };
        MenuFlyoutItem Item(string title, EndpointAddition addition) => Build.Item(title, () => Adding?.Invoke(addition));
        menu.Items.Add(Item(_endpoints.Store.Catalog.Label(EndpointKind.Tailscale) + "…", EndpointAddition.Tailscale));
        menu.Items.Add(Item(_endpoints.Store.Catalog.Label(EndpointKind.WireGuard) + "…", EndpointAddition.WireGuard));
        menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(Item(Words.Text(TextTable.Message, "endpoint_own_server"), EndpointAddition.TailscaleOwnServer));
        menu.ShowAt(_add);
    }

    private void Group(PageKind[] pages, double gap)
    {
        foreach (var page in pages)
        {
            if (!Pages.Ready(page)) continue;
            var item = Make(page, Pages.Title(page)).Item.Margin(0, gap, 0, 0);
            if (page == PageKind.Insight)
            {
                // It opens beside the page, which stays the one that is chosen.
                item.SelectsOnInvoked = false;
                AutomationProperties.SetName(item, Pages.Title(page) + L.Get("OpenSeparateSuffix"));
                ToolTipService.SetToolTip(item, L.Get("OpenInsightsInASeparateWindow"));
            }
            _view.MenuItems.Add(item);
            gap = 0;
        }
    }

    private Entry Make(PageKind page, string title, string? endpoint = null)
    {
        var badge = Build.Text("", 12, Theme.Caption);
        var warning = Symbol.WarningFilled.View(12, Theme.Reject);
        warning.Visibility = Visibility.Collapsed;
        var item = new NavigationViewItem
        {
            Icon = Signs.Of(page).Icon(), HorizontalContentAlignment = HorizontalAlignment.Stretch,
            Content = Build.Columns("*,auto,auto", 6, new TextBlock { Text = title, TextTrimming = TextTrimming.CharacterEllipsis }, badge, page == PageKind.Insight ? Symbol.Outward.View(10, Theme.Caption) : warning),
        };
        AutomationProperties.SetName(item, title);
        var entry = new Entry(page, endpoint, item, badge, warning);
        _entries.Add(entry);
        return entry;
    }

    private void Fill()
    {
        bool usable = _endpoints.Store.State == RunState.Running;
        _add.IsEnabled = usable && !_endpoints.Store.Catalog.IsEmpty && _endpoints.Store.Config?.ManagedSections?.Contains("endpoints") != true;
        IReadOnlyList<Component> all = usable ? _endpoints.All : [];
        var shown = _entries.Where(e => e.Endpoint is not null).ToList();
        if (!shown.Select(e => (e.Endpoint, e.Page)).SequenceEqual(all.Select(c => ((string?)c.Name, Pages.For(c.Type)))))
        {
            foreach (var entry in shown)
            {
                _entries.Remove(entry);
                _view.MenuItems.Remove(entry.Item);
            }
            foreach (var c in all)
            {
                string name = c.Name;
                var item = Make(Pages.For(c.Type), name, name).Item;
                ToolTipService.SetToolTip(item, $"{name} · {_endpoints.Store.Catalog.Label(c.Type)}");
                item.Menu(() => new()
                {
                    Items =
                    {
                        Build.Item(L.Get("DeleteEndpoint"), () =>
                        {
                            if (_endpoints.All.FirstOrDefault(e => e.Name == name) is { } now) Removing?.Invoke(now);
                        }, Symbol.Delete, _endpoints.Store.Editable(name)),
                    },
                });
                _view.MenuItems.Insert(_view.MenuItems.IndexOf(_add), item);
            }
            Select(_selected.Page, _selected.Endpoint);
        }
        foreach (var entry in _entries.Where(e => e.Endpoint is not null))
        {
            bool needs = all.FirstOrDefault(c => c.Name == entry.Endpoint) is { } c && _endpoints.NeedsUser(c);
            entry.Warning.Visibility = needs ? Visibility.Visible : Visibility.Collapsed;
            ToolTipService.SetToolTip(entry.Warning, Words.Word("state_store.attention"));
        }
    }

    private (PageKind Page, string? Endpoint) _selected;

    /// <param name="endpoint">The endpoint an endpoint's page shows.</param>
    public void Select(PageKind page, string? endpoint = null)
    {
        _selected = (page, endpoint);
        _view.SelectedItem = _entries.Find(e => (e.Page, e.Endpoint) == _selected)?.Item;
    }

    /// <summary>Gives the shown page's entry the focus, without the frame it wears while the keyboard moves it.</summary>
    public void Take() => _entries.Find(e => (e.Page, e.Endpoint) == _selected)?.Item.Focus(FocusState.Pointer);

    public void SetBadge(PageKind page, string text)
    {
        if (_entries.Find(e => e.Page == page) is { } entry) entry.Badge.Text = text;
    }
}

/// <summary>The line between the sidebar and the page: drags its width.</summary>
public sealed partial class Splitter : Grid
{
    private double? _from;

    public event Action<double>? Dragged;
    public event Action? Dropped;

    public Splitter()
    {
        Width = 7;
        Background = Theme.T1.Fade(0).Brush;
        ProtectedCursor = Microsoft.UI.Input.InputSystemCursor.Create(Microsoft.UI.Input.InputSystemCursorShape.SizeWestEast);
        PointerPressed += (_, e) =>
        {
            _from = e.GetCurrentPoint(this).Position.X;
            CapturePointer(e.Pointer);
        };
        PointerMoved += (_, e) =>
        {
            if (_from is { } from) Dragged?.Invoke(e.GetCurrentPoint(this).Position.X - from);
        };
        PointerReleased += (_, e) =>
        {
            _from = null;
            ReleasePointerCapture(e.Pointer);
            Dropped?.Invoke();
        };
        PointerCaptureLost += (_, _) => _from = null;
    }
}
