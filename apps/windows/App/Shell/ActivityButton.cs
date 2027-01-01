using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>The clock in the title bar: marked while something waits for the user, it opens what waits and what happened lately.</summary>
public sealed partial class ActivityButton : Grid
{
    private readonly AppContext _app;
    private readonly ActivityModel _model;
    private readonly Button _button;
    private readonly Microsoft.UI.Xaml.Shapes.Ellipse _flag;

    /// <summary>The user looks at what waits.</summary>
    public event Action? Opens;

    public ActivityButton(AppContext app)
    {
        _app = app;
        _model = app.Activity;
        VerticalAlignment = VerticalAlignment.Center;
        _button = Build.IconButton(Symbol.History, "", Open, 16, 34);
        _flag = new Microsoft.UI.Xaml.Shapes.Ellipse { Width = 8, Height = 8, IsHitTestVisible = false }
            .Align(HorizontalAlignment.Right, VerticalAlignment.Top).Margin(0, 6, 5, 0);
        Children.Add(_button);
        Children.Add(_flag);
        app.Life.Hears(Update, on => _model.Changed += on, on => _model.Changed -= on);
        app.Life.Hears(Update, on => app.Update.Changed += on, on => app.Update.Changed -= on);
        Update();
    }

    private void Open()
    {
        Opens?.Invoke();
        var panel = new ActivityPanel(_app, _model);
        panel.ShowAt(_button);
        _model.Load();
    }

    private void Update()
    {
        Visibility = _app.Store.State == RunState.Running ? Visibility.Visible : Visibility.Collapsed;
        int waiting = _model.Now.Pending.Count;
        var news = _model.News;
        var version = _app.Update.IsNews ? _app.Update.Release : null;
        _flag.Visibility = waiting > 0 || news is not null || version is not null ? Visibility.Visible : Visibility.Collapsed;
        _flag.Fill = (waiting > 0 ? Theme.Reject : Theme.T2).Brush;
        _button.Tip(string.Join(L.Get("Comma"), new[] { L.Get("History"), news is null ? null : AgentText.Title(news), version is null ? null : UpdateLook.New(version.Version), waiting > 0 ? L.F("ChangeCount", waiting, Words.Word("state_store.attention")) : null }.OfType<string>()));
    }
}

/// <summary>What waits for the user, and the last hour.</summary>
public sealed partial class ActivityPanel : Flyout
{
    private const double Wide = 388;

    private readonly AppContext _app;
    private readonly ActivityModel _model;
    private readonly Segments<bool> _views;
    private readonly StackPanel _list = new() { Padding = new(18, 0, 18, 6) };
    private readonly Ticker _again;
    private Activity? _shown;
    private string? _open;
    private ulong? _undoing;
    private string? _version;
    private bool _picked;
    private readonly bool _news;

    public ActivityPanel(AppContext app, ActivityModel model)
    {
        (_app, _model, _news) = (app, model, model.News is not null);
        Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.Bottom;
        this.Grounded();
        _views = new(L.Get("History"), [(true, Words.Word("state_store.attention")), (false, L.Get("LastHour"))], true) { HorizontalAlignment = HorizontalAlignment.Center, Margin = new(0, 14, 0, 6) };
        _views.Picked += _ =>
        {
            _picked = true;
            Fill(true);
        };
        Content = Build.Rows("auto,*", 0, _views, new ScrollViewer { Content = _list, MaxHeight = 400 }).Sized(Wide);
        _again = new(TimeSpan.FromSeconds(15), _model.Load);
        Opened += (_, _) => _again.Start();
        Closed += (_, _) =>
        {
            _again.Stop();
            _model.Changed -= Changed;
            _app.Update.Changed -= Changed;
        };
        _model.Changed += Changed;
        _app.Update.Changed += Changed;
        Fill(true);
    }

    private void Changed() => Fill(false);

    private void Fill(bool always)
    {
        var now = _model.Now;
        // It opens on what an agent changed since the last look, else on what waits, when something does; after that only the user turns it.
        if (!_picked) _views.Value = now.Pending.Count > 0 && !_news;
        _views.SetLabel(true, Words.Word("state_store.attention") + (now.Pending.Count > 0 ? $" {now.Pending.Count}" : ""));
        if (!always && _shown is { } was && was.Pending.SequenceEqual(now.Pending) && was.Current.SequenceEqual(now.Current) && was.Recent.SequenceEqual(now.Recent) && was.Changes.SequenceEqual(now.Changes) && _undoing == _app.Store.Undoing && _version == _app.Update.Release?.Version) return;
        (_shown, _undoing, _version) = (now, _app.Store.Undoing, _app.Update.Release?.Version);
        _list.Children.Clear();
        _app.Update.Tell();
        if (_views.Value)
        {
            Issues(now.Pending);
            if (_version is not null) Newer(_version);
            else if (now.Pending.Count == 0) Empty(Symbol.Check, L.Get("NothingNeedsYourAttention"));
            return;
        }
        if (_version is not null) Newer(_version);
        foreach (var change in now.Changes) Agent(change);
        _model.Look();
        if (now.Current.Count > 0)
        {
            Heading(L.Get("Current"));
            Issues(now.Current);
        }
        if ((now.Changes.Count + now.Current.Count > 0 || _version is not null) && now.Recent.Count > 0) Heading(L.Get("MomentsAgo"));
        foreach (var e in now.Recent) Happened(e);
        if (_version is null && now.Changes.Count + now.Current.Count + now.Recent.Count == 0) Empty(Symbol.Clock, _model.Loaded ? L.Get("NoEventsInTheLastHour") : L.Get("Loading"));
    }

    private void Heading(string text) => _list.Children.Add(Build.Text(text, 12, Theme.Caption, Build.Medium).Margin(0, 10, 0, 2));

    private void Line()
    {
        if (_list.Children.Count > 0 && _list.Children[^1] is not TextBlock) _list.Children.Add(Build.Rule());
    }

    private void Empty(Symbol symbol, string text)
    {
        var column = Build.Column(10, symbol.View(20, Theme.T3), Build.Text(text, 13, Theme.Caption));
        column.HorizontalAlignment = HorizontalAlignment.Center;
        column.Margin = new(0, 34, 0, 40);
        _list.Children.Add(column);
    }

    private void Issues(IReadOnlyList<ActivityItem> items)
    {
        foreach (var item in items)
        {
            Line();
            bool open = _open == item.Key;
            var words = Build.Column(3, Build.Wrapping(item.Text, 13.5));
            if (item.Detail is { } detail) words.Children.Add(Build.Wrapping(detail, 12, Theme.Caption));
            var sign = Signs.Of(item, _app.Store);
            var head = Build.Columns("20,*,auto", 11, sign.View(sign.Beside(15), Theme.T2), words, (open ? Symbol.Expand : Symbol.Right).View(9, Theme.T3));
            foreach (var part in head.Children.OfType<FrameworkElement>()) part.VerticalAlignment = VerticalAlignment.Top;
            ((FrameworkElement)head.Children[2]).Margin = new(0, 5, 0, 0);
            var button = Build.Quiet(head, () =>
            {
                _open = open ? null : item.Key;
                Fill(true);
                // The list was laid anew; the focus stays on the one pressed.
                _list.Children.OfType<Button>().FirstOrDefault(b => b.Tag as string == item.Key)?.Focus(FocusState.Programmatic);
            }, 8);
            button.HorizontalAlignment = HorizontalAlignment.Stretch;
            button.HorizontalContentAlignment = HorizontalAlignment.Stretch;
            button.Padding = new(8, 9, 8, 9);
            button.Named(Words.Join(item.Text, item.Detail));
            button.Tag = item.Key;
            _list.Children.Add(button);
            if (!open) continue;
            var more = Build.Column(8);
            more.Margin = new(31, 0, 0, 12);
            if (item.SinceMs is { } since) more.Children.Add(Build.Text(L.F("StartedAt", Format.Moment(since, Clock.Now)), 12, Theme.Caption));
            var actions = Build.Row(8);
            foreach (var (text, act) in Actions(item))
            {
                var press = new Button { Content = text, FontSize = 12.5, Padding = new(12, 4, 12, 5), MinHeight = 0 };
                press.Click += (_, _) =>
                {
                    Hide();
                    act();
                };
                actions.Children.Add(press);
            }
            if (actions.Children.Count > 0) more.Children.Add(actions);
            _list.Children.Add(more);
        }
    }

    /// <summary>The version of the app that is here, in either list: it waits, and does not press.</summary>
    private void Newer(string version)
    {
        Line();
        var press = new Button { Content = L.Get("Update"), FontSize = 12.5, Padding = new(12, 4, 12, 5), MinHeight = 0 };
        press.Click += (_, _) =>
        {
            Hide();
            _app.ShowUpdate();
        };
        var row = Build.Columns("20,*,auto", 11, Symbol.Download.View(15, Theme.T2).Align(HorizontalAlignment.Center), Build.Wrapping(UpdateLook.New(version), 13.5), press);
        row.Padding = new(0, 9, 0, 9);
        _list.Children.Add(row);
    }

    /// <summary>What an agent changed: its words show all of it, the button puts it back.</summary>
    private void Agent(AgentChange c)
    {
        Line();
        var words = Build.Column(3, Build.Wrapping(AgentText.Title(c), 13.5), Build.Wrapping(Words.Join(Format.HourMinute(c.AtMs), AgentText.Detail(c)), 12, Theme.Caption));
        void Look()
        {
            Hide();
            _app.ShowChange(c.Id);
        }
        void Open()
        {
            _app.Store.SetError(null);
            Look();
        }
        var look = Build.Quiet(Build.Columns("20,*", 11, Symbol.Edit.View(15, Theme.T2).Align(HorizontalAlignment.Center, VerticalAlignment.Top), words), Open, 8);
        look.HorizontalAlignment = HorizontalAlignment.Stretch;
        look.HorizontalContentAlignment = HorizontalAlignment.Stretch;
        look.Padding = new(8, 9, 8, 9);
        var press = new Button { Content = c.Undoable ? L.Get("Undo") : L.Get("View"), FontSize = 12.5, Padding = new(12, 4, 12, 5), MinHeight = 0, IsEnabled = _app.Store.Undoing is null };
        press.Click += async (_, _) =>
        {
            // Put back, it goes from the list.
            if (!c.Undoable) Open();
            else if (await _app.Store.UndoAgent(c.Id)) Look();
        };
        _list.Children.Add(Build.Columns("*,auto", 12, look, press));
    }

    /// <summary>What the kernel offers for it, else the page that shows what it is about.</summary>
    private IEnumerable<(string Text, Action Act)> Actions(ActivityItem item)
    {
        var o = new List<(string, Action)>();
        string name = item.About?.Name ?? "";
        var aim = NoticeAim.Of(item);
        foreach (var button in item.Buttons)
        {
            if (KernelButtons.For(_app, button, aim) is { } act) o.Add((Words.Button(button), () => _ = act()));
        }
        if (item.Viewer is { } viewer) o.Add((NoticeAim.EndViewing, () => _ = _app.Store.LetLook(viewer, false)));
        if (o.Count > 0) return o;
        return item.About?.Kind switch
        {
            ConclusionObjectKind.Node or ConclusionObjectKind.Group => [(L.F("ViewObject", Words.Node), () => _app.Go(PageKind.Nodes, name))],
            ConclusionObjectKind.RuleSet => [(Words.Button(ConclusionButton.OpenRuleSet), () => _app.Go(PageKind.Rules, RulesPage.SetTarget + name))],
            _ => [],
        };
    }

    private void Happened(ActivityEvent e)
    {
        Line();
        var words = Build.Column(3, Build.Wrapping(e.Text));
        if (e.Detail is { Length: > 0 } detail) words.Children.Add(Build.Wrapping(detail, 12, Theme.Caption));
        if (e.EndedMs is { } over && over >= e.AtMs) words.Children.Add(Build.Text(L.Get("Duration") + (over - e.AtMs < Traffic.MinuteMs ? L.Get("UnderMin") : Format.Duration(over - e.AtMs)), 12, Theme.Caption));
        var time = Build.Text(Format.HourMinute(e.EndedMs ?? e.AtMs), 12, Theme.Caption);
        FrameworkElement end = Build.Text(e.Ending ?? "", 12, Theme.Caption);
        if (e.Undoable)
        {
            var undo = new Button { Content = L.Get("Undo"), FontSize = 12.5, Padding = new(12, 4, 12, 5), MinHeight = 0 };
            undo.Click += (_, _) =>
            {
                undo.IsEnabled = false;
                _ = _model.TakeBack(e);
            };
            end = undo;
        }
        time.VerticalAlignment = VerticalAlignment.Top;
        time.Margin = new(0, 1, 0, 0);
        var look = Build.Quiet(Build.Columns("auto,*", 12, time, words), () =>
        {
            Hide();
            Lead(e.Place);
        }, 8);
        look.HorizontalAlignment = HorizontalAlignment.Stretch;
        look.HorizontalContentAlignment = HorizontalAlignment.Stretch;
        look.Padding = new(8, 9, 8, 9);
        _list.Children.Add(Build.Columns("*,auto", 12, look.Named(Words.Join(e.Text, e.Detail)), end));
    }

    private void Lead(ActivityPlace place)
    {
        if (place is ActivityPlace.About { Aim.Change: { } change }) _app.ShowChange(change);
        else
        {
            var (page, target) = place is ActivityPlace.At at ? (at.Page, at.Target) : Pages.For(((ActivityPlace.About)place).Aim, name => _app.Endpoints.All.FirstOrDefault(e => e.Name == name)?.Type);
            _app.Go(page, target);
        }
    }
}
