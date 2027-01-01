using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;
using Windows.System;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>
/// The main window: sidebar, title bar with the kernel's controls, and the page under it. Closed,
/// it only goes out of sight, to come back as it was; a while later it is let go.
/// </summary>
public sealed partial class MainWindow : Window
{
    private readonly KernelStore _store;
    private readonly Preferences _preferences;
    private readonly AppContext _app;
    private readonly Dictionary<PageKind, Page> _made = [];
    private readonly OtherBar _otherBar;
    /// <summary>The configuration, not in use, whose page is shown.</summary>
    private KernelStore? _other;
    private bool _using;
    private readonly GuideView _guide;
    private readonly List<UIElement> _usual;
    private readonly Grid _root = new() { Language = L.Current.Name }, _content = new(), _holder = new(), _place = new();
    /// <summary>Its content is there, which a dialog needs.</summary>
    private readonly TaskCompletionSource _there = new();
    private readonly WindowFrame _frame;
    private readonly Resident _host;
    private readonly Sidebar _sidebar;
    private readonly Splitter _splitter = new() { HorizontalAlignment = HorizontalAlignment.Left };
    private readonly ColumnDefinition _side = new();
    private readonly TextBlock _title = Build.Text("", 14.5, null, Build.Semibold), _subtitle = Build.Text("", 11.5, Theme.Caption);
    private readonly StackPanel _brand;
    private readonly Button _toggle;
    private readonly Toolbar _toolbar;
    private readonly Unavailable _unavailable;
    private readonly Foot _foot;
    private readonly NoticeLayer _notices;
    private Page? _shown;
    /// <summary>What the page is to show when it opens with the window.</summary>
    private object? _target;
    /// <summary>How far down the page was in the window before this one.</summary>
    private IReadOnlyList<double> _stood = [];
    /// <summary>The page shown is open.</summary>
    private bool _reading;
    private PageKind _page;
    private string? _endpoint;
    private readonly OfferLayer _offers;
    private bool _ended;
    private readonly Ticker _counting;

    public WindowFrame Frame => _frame;
    /// <summary>No dialog is open, so one can be.</summary>
    public bool IsFree => EditorDialog.CanOpen(_root);
    public bool ShowsNotices => _app.First.Known && !_app.First.Covers && !_ended && !_host.Quitting && _frame.IsInFront && _frame.InSight && IsFree;

    public MainWindow(AppContext app, Resident host, Whereabouts left, (int Width, int Height)? size)
    {
        (_app, _host, _store, _preferences) = (app, host, app.Store, app.Preferences);
        var (store, preferences, first, nearby, endpoints, life) = (app.Store, app.Preferences, app.First, app.Nearby, app.Endpoints, app.Life);
        _otherBar = new(UseOther, () => { if (_other?.Profile is { } name) Go(PageKind.Config, name); });
        _holder.RowDefinitions.Add(new() { Height = GridLength.Auto });
        _holder.RowDefinitions.Add(new());
        _holder.Children.Add(_otherBar);
        _holder.Children.Add(_place.At(row: 1));
        _sidebar = new(endpoints, life, _holder);
        _frame = new(this, _root, "Rivulet", preferences, life, WashReach.Far, () => first.Covers ? [] : _toolbar!.Children.OfType<FrameworkElement>().Append(_toggle!), width => _content.Margin = new(24, 0, width + 10, 0));
        _foot = new(store, () =>
        {
            store.SetError(null);
            _other?.SetError(null);
        });
        _toolbar = new(_app);
        _notices = new(_app, _toolbar.Activity, () => ShowsNotices);
        _unavailable = new(app, first.Resume, () => Go(PageKind.Config, null));

        _toggle = Build.IconButton(Symbol.Sidebar, L.Get("Sidebar"), ToggleSidebar, 15, 36);
        _brand = Build.Row(10, Signs.Rivulet.View(18, Theme.T1), Build.Text("Rivulet", 12.5));
        _brand.VerticalAlignment = VerticalAlignment.Center;
        _brand.Margin = new(Sidebar.Rail + 4, 0, 0, 0);
        _brand.IsHitTestVisible = false;

        _root.ColumnDefinitions.Add(_side);
        _root.ColumnDefinitions.Add(new());
        _root.RowDefinitions.Add(new() { Height = new(WindowFrame.BarHeight) });
        _root.RowDefinitions.Add(new());
        // The page's ground and its color begin at the window's top; under the sidebar the color lies on the window's material.
        Grid.SetRowSpan(_frame.Ground, 2);
        Grid.SetRowSpan(_frame.Side, 2);
        Grid.SetColumnSpan(_sidebar, 2);
        Grid.SetColumnSpan(_frame.Bar, 2);
        // Text made larger has no room for two lines in the title bar: then they stand side by side.
        FrameworkElement titles = Build.TextScale <= 1.3 ? Build.Column(0, _title, _subtitle) : Build.Columns("auto,*", 12, _title, _subtitle.Margin(0, 4, 0, 0));
        titles.VerticalAlignment = VerticalAlignment.Center;
        titles.IsHitTestVisible = false;
        _content.Children.Add(Build.Columns("*,auto", 16, titles, _toolbar));
        _splitter.Margin = new(-4, 0, 0, 0);
        Grid.SetRowSpan(_foot, 2);
        Grid.SetColumnSpan(_notices, 2);
        foreach (var part in new FrameworkElement[]
        {
            _frame.Side, _frame.Ground.At(column: 1), _sidebar.At(row: 1), _frame.Bar, _brand, _content.At(column: 1), _splitter.At(row: 1, column: 1), _foot.At(column: 1), _notices.At(row: 1),
        }) _root.Children.Add(part);
        _root.Children.Add(_toggle.Align(HorizontalAlignment.Left).Margin((Sidebar.Rail - 36) / 2, 0, 0, 0));
        _usual = [.. _root.Children.Where(c => c != _frame.Bar && c != _foot && c != _notices)];
        _guide = new(_app) { Visibility = Visibility.Collapsed };
        Grid.SetRowSpan(_guide, 2);
        Grid.SetColumnSpan(_guide, 2);
        _root.Children.Insert(0, _guide);
        life.Hears(Guide, on => first.Changed += on, on => first.Changed -= on);
        _offers = new(nearby, life, _root, () =>
        {
            // The question is here, and must not wait unseen behind the app's other window.
            if (_host.InsightInFront) Show();
        });
        life.Hears<Action<string, string?>>(Taken, on => nearby.Told += on, on => nearby.Told -= on);
        _root.Loaded += (_, _) => _there.TrySetResult();
        _frame.Fill(host.Look);

        _sidebar.Picked += (page, endpoint) => Go(page, endpoint);
        _sidebar.Adding += type => EndpointDialog.Add(_root, _app, type);
        _sidebar.Removing += endpoint => EndpointDialog.Remove(_root, _app, endpoint);
        life.Hears(Forsake, on => endpoints.Changed += on, on => endpoints.Changed -= on);
        _splitter.Dragged += by => Side(_preferences.SidebarWidth + by);
        _splitter.Dropped += _preferences.Save;
        life.Hears(Update, on => store.Changed += on, on => store.Changed -= on);
        _counting = new(TimeSpan.FromSeconds(5), Count);
        life.Hears(Count, on => store.Reopened += on, on => store.Reopened -= on);
        Keys();
        _frame.Place(size is null ? preferences.Window : null, size is null && preferences.Maximized, size is { } s ? (s.Width, s.Height) : (1100, 720), (900, 520));
        ArrangeSidebar();
        life.Hears<TypedEventHandler<AppWindow, AppWindowClosingEventArgs>>(Closing, on => AppWindow.Closing += on, on => AppWindow.Closing -= on);
        life.Hears<TypedEventHandler<AppWindow, AppWindowChangedEventArgs>>((_, _) => Watch(), on => AppWindow.Changed += on, on => AppWindow.Changed -= on);
        // The one in front is told of a moment after this.
        life.Hears<TypedEventHandler<object, WindowActivatedEventArgs>>((_, e) =>
        {
            if (_reading && e.WindowActivationState != WindowActivationState.Deactivated && _shown is SettingsPage settings) settings.RefreshPermission();
            DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, () =>
            {
                if (_ended) return;
                if (_frame.IsInFront) _notices.Activated();
                else _notices.Close();
            });
        }, on => Activated += on, on => Activated -= on);
        Go(left.Page, left.Target);
        _stood = left.Stood;
        Forsake();
        Guide();
        // Something has the focus from the start, or no key would arrive; opened from the keyboard it would wear a frame nobody moved there.
        Activated += Begin;
    }

    private void Begin(object sender, WindowActivatedEventArgs e)
    {
        if (e.WindowActivationState == WindowActivationState.Deactivated) return;
        Activated -= Begin;
        DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, () => { if (!_app.First.Covers && EditorDialog.CanOpen(_root)) _sidebar.Take(); });
    }

    // The window

    public void Show()
    {
        _frame.Show();
        Watch();
        (var stood, _stood) = (_stood, []);
        Scroll(stood);
    }

    /// <summary>Keeps the page where one like it stood until its lists have settled in their columns: laid out again, they begin at the top.</summary>
    private void Scroll(IReadOnlyList<double> stood)
    {
        if (stood.All(at => at == 0)) return;
        var page = _shown!;
        var last = DateTime.UtcNow.AddSeconds(0.5);
        void Keep(object? sender, object? e)
        {
            if (_shown != page || _ended || DateTime.UtcNow > last)
            {
                _place.LayoutUpdated -= Keep;
                return;
            }
            var now = Build.Scrollers(page).ToList();
            if (now.Count != stood.Count) return;
            foreach (var (scroll, at) in now.Zip(stood)) if (Math.Abs(scroll.VerticalOffset - at) > 0.5 && scroll.ScrollableHeight >= at) scroll.ChangeView(null, at, null, true);
        }
        _place.LayoutUpdated += Keep;
        _place.UpdateLayout();
    }

    // A newer version of the app

    /// <param name="go">The user wants it already; only a page had to ask first.</param>
    public async void ShowUpdate(bool go)
    {
        await _there.Task;
        await Task.Yield();
        if (_app.Update.Release is not { } release || !EditorDialog.CanOpen(_root)) return;
        if (go && Held is { } more)
        {
            Pass(more, () => ShowUpdate(true));
            return;
        }
        _notices.Close();
        _app.Update.Tell();
        Remember();
        // Edits are asked about on their page, so this leaves the screen for them.
        if (await UpdateDialog.Open(_root, _app.Update, release, () => Held is not null, go) && Held is { } holding) Pass(holding, () => ShowUpdate(true));
    }

    /// <summary>The page reads only while the window is in sight, and at once when it comes back.</summary>
    private void Watch()
    {
        if (_ended) return;
        _app.Nearby.Place(_frame.IsOpen, _frame.InSight);
        _unavailable.Watch(_frame.InSight);
        if (!_frame.InSight) _notices.Close();
        if (!_frame.InSight) _counting.Stop(); else if (!_counting.Runs) _counting.Start();
        if (_shown is null || _frame.InSight == _reading) return;
        _reading = !_reading;
        if (!_reading)
        {
            _shown.Exit();
            return;
        }
        object? target = _target;
        _target = null;
        _shown.Enter(target);
        Count();
    }

    /// <summary>What another device gave is among the configurations now, or did not come.</summary>
    private void Taken(string said, string? made) => _foot.Say(said, made is null ? null : L.Get("Use"), made is null ? null : () =>
        _ = _store.Perform(L.Get("SwitchFailed"), () => _store.Connection.Call(Methods.ProfileSwitch, new ProfileSelection { Actor = KernelStore.Actor, Name = made })));

    /// <summary>What an agent changed, over the configuration's versions. One no longer listed leaves the versions alone.</summary>
    public async void ShowChange(ulong id)
    {
        Go(PageKind.Config, null);
        await _there.Task;
        // Shown again after it was hidden, the window has no focus to give a dialog yet.
        DispatcherQueue.TryEnqueue(async () => await AgentDialog.Open(_store, id, _root));
    }

    /// <summary>A login notification may be old. Offer the usual confirmation only while this endpoint still needs a login.</summary>
    public async void ConfirmRemoval(string name)
    {
        await _there.Task;
        if (_ended || !_frame.InSight || _app.First.Covers || !EditorDialog.CanOpen(_root)) return;
        if (_app.Endpoints.All.FirstOrDefault(e => e.Name == name && e.Type == EndpointKind.Tailscale) is { } endpoint
            && _store.Attention.Any(a => a is AttentionItem.TailscaleNeedsLogin login && login.Data.Endpoint == name))
            EndpointDialog.Remove(_root, _app, endpoint);
        else _foot.Say(L.Get("ThisSignInNotificationHasExpired"), null, null);
    }

    /// <summary>It goes with the app.</summary>
    public void End()
    {
        if (_frame.IsOpen) Remember();
        if (_reading) _shown?.Exit();
        _reading = false;
        _ended = true;
        _counting.Stop();
        _app.Life.End();
    }

    /// <summary>Closes it for good, unless something of the user's in it still waits: a change not saved, a question, a configuration not in use.</summary>
    /// <returns>Where it was, if it went.</returns>
    public Whereabouts? Release()
    {
        if (_asking || _using || _other is not null || !IsFree || _shown is not { Holds: false } || _made.Values.Any(p => p.Keeps)) return null;
        var left = new Whereabouts(_page, _target ?? _endpoint ?? _shown.Spot, _page == PageKind.Home ? [] : [.. Build.Scrollers(_shown).Select(s => s.VerticalOffset)]);
        End();
        foreach (var page in _made.Values) Lifetime.End(page);
        _frame.Close();
        return left;
    }

    private void Closing(AppWindow sender, AppWindowClosingEventArgs e)
    {
        if (_ended) return;
        // The insight can stay without this window, which is then only out of sight.
        bool ends = !_preferences.KeepInTray && !_host.HasInsight;
        if ((ends ? Held : _shown is { Holds: true } ? _shown : null) is { } holding)
        {
            e.Cancel = true;
            Pass(holding, () => Native.PostClose(AppWindow));
            return;
        }
        var saved = Task.WhenAll(_store.ProxyPort.Finish(), _store.PanelPort.Finish());
        if (ends && !saved.IsCompleted)
        {
            e.Cancel = true;
            CloseAfterSave(saved);
            return;
        }
        Remember();
        if (ends)
        {
            _host.Quit();
            return;
        }
        e.Cancel = true;
        _frame.Hide();
        (_made.GetValueOrDefault(PageKind.Home) as HomePage)?.Renew();
        Watch();
        _host.Closed();
    }

    private async void CloseAfterSave(Task saved)
    {
        await saved;
        if (!_ended) Native.PostClose(AppWindow);
    }

    private void Remember()
    {
        (_preferences.Window, _preferences.Maximized) = _frame.Kept(_preferences.Window);
        _preferences.Page = _endpoint is null ? _page : PageKind.Home;
        _preferences.Save();
    }

    // The sidebar

    /// <summary>How many connections there are, beside the page that lists them.</summary>
    private async void Count()
    {
        if (!_frame.InSight) return;
        var stats = _store.State == RunState.Running ? await _store.Try(Methods.StatsGet) : null;
        if (_ended) return;
        _sidebar.SetBadge(PageKind.Insight, stats is not null && stats.ActiveFlows > stats.OwnFlows ? Format.Count(stats.ActiveFlows - stats.OwnFlows) : "");
    }

    private static double Wide(double width) => Math.Clamp(width, 176, 290);

    private void Side(double width)
    {
        _preferences.SidebarWidth = Wide(width);
        ArrangeSidebar();
    }

    private void ToggleSidebar()
    {
        _preferences.SidebarHidden = !_preferences.SidebarHidden;
        _preferences.Save();
        ArrangeSidebar();
    }

    private void ArrangeSidebar()
    {
        bool hidden = _preferences.SidebarHidden;
        // The file may say anything, and a width below nothing ends the app.
        double width = Wide(_preferences.SidebarWidth);
        _side.Width = new(hidden ? Sidebar.Rail : width);
        _sidebar.Arrange(width, !hidden);
        _brand.Visibility = _splitter.Visibility = hidden || _app.First.Covers ? Visibility.Collapsed : Visibility.Visible;
    }

    // Pages

    /// <summary>First use has the whole window; everything else waits behind it.</summary>
    private void Guide()
    {
        bool on = _app.First.Covers;
        if (on == (_guide.Visibility == Visibility.Visible)) return;
        foreach (var part in _usual) part.Visibility = on ? Visibility.Collapsed : Visibility.Visible;
        ArrangeSidebar();
        // While the guide is still there: the focus in something that goes away jumps to the window's first button.
        if (!on)
        {
            _root.UpdateLayout();
            _sidebar.Take();
        }
        _guide.Visibility = on ? Visibility.Visible : Visibility.Collapsed;
        _frame.Regions();
        if (on) _guide.Take();
    }

    /// <summary>Shows a page of a configuration that is not in use, until the user goes anywhere else.</summary>
    public void Visit(string profile, PageKind page, object? target)
    {
        var other = new KernelStore(profile, _store);
        Go(page, target, other);
        other.Changed += Overtaken;
        other.Watch();
    }

    /// <summary>It is in use now, or gone. An editor that is open stays, and says so when it saves.</summary>
    private void Overtaken()
    {
        Update();
        if (_other is not { Ended: { } ended } other || _using || _shown?.Holds == true || !EditorDialog.CanOpen(_root)) return;
        if (other.InUseNow) Go(_page, null);
        else
        {
            Go(PageKind.Config, null);
            _store.SetError(ended);
        }
    }

    /// <summary>The page goes on with the same configuration, in use now, where it was.</summary>
    private async Task<bool> UseOther()
    {
        if (_other?.Profile is not { } name || _using) return false;
        if (_shown is { Holds: true } holding && !await holding.Leave()) return false;
        _using = true;
        Update();
        bool done = await _store.Use(name);
        _using = false;
        if (!done || _other?.Profile != name || _shown is not { } was)
        {
            Update();
            return done;
        }
        var stood = Build.Scrollers(was).Select(s => s.VerticalOffset).ToList();
        Go(_page, was.Spot);
        Scroll(stood);
        return true;
    }

    /// <summary>The page with something unsaved that the end of the app would lose. Without a kernel nothing can be saved, and what is kept cannot be shown.</summary>
    public Page? Held => _shown is { Holds: true } ? _shown : _store.Status.IsOpen ? _made.Values.FirstOrDefault(p => p.Keeps) : null;

    /// <summary>Asks what becomes of what the page holds unsaved, and goes on where it can be left.</summary>
    public async void Pass(Page page, Action next)
    {
        if (_asking) return;
        _asking = true;
        Show();
        if (page != _shown)
        {
            Go(_made.First(m => m.Value == page).Key, null);
            _place.UpdateLayout();
        }
        bool free = await page.Leave();
        _asking = false;
        if (free) next();
    }

    private bool _asking;

    public void Say(string text, string? action, Action? act, string? about)
    {
        _foot.Say(text, action, act, about);
    }

    /// <summary>What is said stands beside a panel of the page, not over it.</summary>
    private void Shifted() => _foot.Stand(_shown?.Aside ?? 0);

    public void Go(PageKind page, object? target) => Go(page, target, null);

    private void Go(PageKind page, object? target, KernelStore? other)
    {
        if (page == PageKind.Insight)
        {
            _app.Go(page, target);
            return;
        }
        if (_shown is { Holds: true } holding)
        {
            Pass(holding, () => Go(page, target, other));
            return;
        }
        string? endpoint = Pages.EndpointType(page) is null ? null : target is TaildropTarget files ? files.Endpoint : target as string;
        if (!Pages.Ready(page) || Pages.EndpointType(page) is not null && endpoint is null) page = PageKind.Home;
        if (_shown is not null && _other is null && other is null && _page == page && target is not TaildropTarget && (target is null || endpoint is not null && endpoint == _endpoint)) return;
        if (_reading) _shown?.Exit();
        if (_other is { } was)
        {
            was.Changed -= Overtaken;
            was.Rest();
            Lifetime.End(_shown!);
        }
        (_page, _other, _stood) = (page, other, []);
        Page? next;
        if (other is not null) next = Pages.Make(page, _app with { Store = other });
        else if (!_made.TryGetValue(page, out next)) _made[page] = next = Pages.Make(page, _app);
        if (_shown is not null) _shown.Shifted -= Shifted;
        _shown = next;
        _shown.Shifted += Shifted;
        Shifted();
        _endpoint = endpoint;
        _sidebar.Select(page, endpoint);
        _frame.Reach = Pages.Wash(page);
        _title.Text = endpoint ?? Pages.Title(page);
        // The window can start hidden; its page opens with it.
        _reading = _frame.InSight;
        if (_reading) next.Enter(target);
        else _target = target;
        Update();
    }

    /// <summary>The endpoint on screen is gone from the configuration.</summary>
    private void Forsake()
    {
        if (_endpoint is { } name && _store.Config is not null && _store.State == RunState.Running && _app.Endpoints.All.All(e => e.Name != name)) Go(PageKind.Home, null);
    }

    private void Update()
    {
        var state = _store.State;
        // Stopped, the kernel still answers: its files, records and settings are there, but nothing runs to look at.
        bool usable = state == RunState.Running || _page == PageKind.Settings || _store.Status.IsOpen && _store.Loaded && _page != PageKind.Home && Pages.EndpointType(_page) is null;
        FrameworkElement showing = usable ? _shown! : _unavailable;
        _otherBar.Show(_other);
        if (_place.Children.Count == 0 || _place.Children[0] != showing)
        {
            // The focus in a page that goes away would jump to the window's first button.
            for (var at = _root.XamlRoot is { } root ? FocusManager.GetFocusedElement(root) as DependencyObject : null; at is not null; at = VisualTreeHelper.GetParent(at))
            {
                if (at == _place) _sidebar.Take();
            }
            var before = _place.Children.FirstOrDefault();
            bool turn = _reading && Motion.IsOn && (before is HomePage && showing == _unavailable || before == _unavailable && showing is HomePage);
            // A quick restart can reverse a fade before the old page has left.
            while (_place.Children.Count > 1)
            {
                Motion.Rest(_place.Children[1]);
                _place.Children.RemoveAt(1);
            }
            if (!turn) _place.Children.Clear();
            _place.Children.Insert(0, showing);
            if (showing is HomePage or Unavailable) showing.IsHitTestVisible = true;
            if (turn)
            {
                before!.IsHitTestVisible = false;
                Motion.Fade(before, 0, 0.12, () =>
                {
                    _place.Children.Remove(before);
                    Motion.Rest(before);
                });
                if (showing == _unavailable) Motion.Appear(showing, 0.28);
            }
        }
        if (state != RunState.Running)
        {
            _sidebar.SetBadge(PageKind.Insight, "");
            (_made.GetValueOrDefault(PageKind.Home) as HomePage)?.Renew();
        }
        _subtitle.Text = state == RunState.Running && _other is null ? _store.CaptureLook?.Status(_store.CaptureBusy) ?? "" : "";
        _subtitle.Visibility = _subtitle.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        // The guide says what is wrong in its own place.
        string? wrong = _app.First.Covers ? null : _other?.ActionError ?? _store.ActionError;
        _foot.Update(wrong);
    }

    private void Keys()
    {
        PageKind[] order = [PageKind.Home, PageKind.Nodes, PageKind.Rules, PageKind.Config, PageKind.Insight, PageKind.Logs];
        var keys = order.Index().Where(x => Pages.Ready(x.Item)).ToDictionary(x => VirtualKey.Number1 + x.Index, x => (Action)(() => Go(x.Item, null)));
        if (Pages.Ready(PageKind.Settings)) keys[(VirtualKey)188] = () => Go(PageKind.Settings, null);
        keys[VirtualKey.F] = () => _shown?.Find();
        keys[VirtualKey.Z] = () => _shown?.Undo();
        keys[VirtualKey.B] = ToggleSidebar;
        keys[VirtualKey.J] = _notices.Toggle;
        _root.PreviewKeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Escape && !Composing.IsActive && IsFree && _notices.Close()) e.Handled = true;
        };
        keys[VirtualKey.W] = () => Native.PostClose(AppWindow);
        _frame.Keys(keys.ToDictionary(k => k.Key, k => (Action)(() =>
        {
            if (k.Key != VirtualKey.J) _notices.Close();
            var shown = _shown;
            k.Value();
            // From a flyout the focus would go back to a button of the page that went away.
            if (_shown != shown) DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, _sidebar.Take);
        })), key => (!_app.First.Covers || key == VirtualKey.W) && (key != VirtualKey.Z || _shown?.CanUndo == true));
    }
}
