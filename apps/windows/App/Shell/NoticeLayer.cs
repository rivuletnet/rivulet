using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;

namespace Rivulet.App;

/// <summary>News floats below the clock, then lands in it. The full list opens over any page.</summary>
public sealed partial class NoticeLayer : Grid
{
    private readonly AppContext _app;
    private readonly ActivityButton _clock;
    private readonly Func<bool> _front;
    private readonly Grid _pile = new() { VerticalAlignment = VerticalAlignment.Top, HorizontalAlignment = HorizontalAlignment.Left };
    private readonly StackPanel _cards = Build.Column(8);
    private readonly ScrollViewer _scroll;
    private readonly Border _shade = new() { Background = new Tint(0x30000000, 0x64000000).Brush, Visibility = Visibility.Collapsed };
    private readonly Border[] _backs = [new(), new()];
    private readonly Border _hour;
    private readonly Ticker _stay, _settle;
    private bool _settled;
    private readonly HashSet<string> _floating = [];
    private readonly Dictionary<string, NoticeCard> _rows = [];
    private List<ActivityItem> _items = [];
    private bool _open, _hover, _focus, _leaving;
    private double _pull;
    private double? _pressed;
    public bool Dragging => _pull < -8;
    private ActivityPanel? _history;

    public bool Stacked => !_open && _floating.Count > 1;

    public NoticeLayer(AppContext app, ActivityButton clock, Func<bool> front)
    {
        (_app, _clock, _front) = (app, clock, front);
        Visibility = Visibility.Collapsed;
        _stay = new(TimeSpan.FromSeconds(3.2), Land, once: true);
        // Let startup, activation and the first layout settle before consuming the first report.
        _settle = new(TimeSpan.FromMilliseconds(500), () =>
        {
            _settled = true;
            Update();
        }, once: true);
        var hour = Build.Quiet(Build.Columns("22,*,auto", 10, Symbol.History.View(15, Theme.T2), Build.Text(L.Get("LastHour"), 13, null, Build.Medium), Symbol.Right.View(11, Theme.T2)), History, 0);
        hour.Padding = new(15, 0, 18, 0);
        hour.MinHeight = 44;
        hour.CornerRadius = new(22);
        _hour = new() { Background = NoticeCard.Paper.Brush, CornerRadius = new(22), Child = hour };
        _scroll = new()
        {
            Content = _cards, VerticalScrollBarVisibility = ScrollBarVisibility.Auto, HorizontalScrollMode = ScrollMode.Disabled,
            IsTabStop = false, RenderTransformOrigin = new(0.5, 0),
        };
        Children.Add(_shade);
        Children.Add(_pile);
        foreach (var (i, back) in _backs.Index())
        {
            double inset = 10 * (i + 1);
            back.CornerRadius = new(24);
            back.IsHitTestVisible = false;
            back.Margin = new(inset, 0, inset, -7 * (i + 1));
            _pile.Children.Insert(0, back);
        }
        _pile.Children.Add(_scroll);
        _shade.Tapped += (_, _) => Close();
        _clock.Click += (_, _) => Toggle();
        SizeChanged += (_, _) => Count();
        _pile.PointerEntered += (_, _) => _hover = true;
        _pile.PointerExited += (_, _) => _hover = false;
        _pile.GotFocus += (_, _) => _focus = true;
        _pile.LostFocus += (_, _) => _focus = false;
        // Buttons capture a mouse press. Follow it in page coordinates, even over a button.
        _pile.AddHandler(PointerPressedEvent, new PointerEventHandler((_, e) =>
        {
            if (!_open && e.Pointer.PointerDeviceType == Microsoft.UI.Input.PointerDeviceType.Mouse && e.GetCurrentPoint(this).Properties.IsLeftButtonPressed)
                _pressed = e.GetCurrentPoint(this).Position.Y;
        }), true);
        _pile.AddHandler(PointerMovedEvent, new PointerEventHandler((_, e) =>
        {
            if (_pressed is not { } start || _open || _leaving) return;
            var point = e.GetCurrentPoint(this);
            if (!point.Properties.IsLeftButtonPressed) Release();
            else if (Dragging || point.Position.Y < start - 8) Pull(point.Position.Y - start);
        }), true);
        _pile.AddHandler(PointerReleasedEvent, new PointerEventHandler((_, _) => { if (_pressed is not null) Release(); }), true);
        _pile.ManipulationDelta += (_, e) =>
        {
            if (!_open && !_leaving && _pressed is null) Pull(e.Cumulative.Translation.Y);
        };
        _pile.ManipulationCompleted += (_, _) => Release();
        LayoutUpdated += (_, _) => Place();
        app.Life.Hears(Update, on => app.Activity.Changed += on, on => app.Activity.Changed -= on);
        app.Life.Hears(Update, on => app.Update.Changed += on, on => app.Update.Changed -= on);
        bool covered = app.First.Covers;
        app.Life.Hears(() =>
        {
            if (covered == app.First.Covers) return;
            covered = app.First.Covers;
            Update();
        }, on => app.First.Changed += on, on => app.First.Changed -= on);
        app.Life.Ends(_stay.Stop);
        app.Life.Ends(_settle.Stop);
        Update();
    }

    private void Pull(double by)
    {
        _pull = Math.Min(0, by);
        Motion.Down(_pile, _pull, 0);
    }

    private void Release()
    {
        _pressed = null;
        if (_open || _leaving || _pull == 0) return;
        if (_pull < -18) Close();
        else Motion.Down(_pile, 0, 0.2);
        _pull = 0;
    }

    private void Place()
    {
        if (Visibility != Visibility.Visible || ActualWidth == 0 || _clock.XamlRoot is null) return;
        double width = Math.Min(380, Math.Max(0, ActualWidth - 28));
        double center = _clock.TransformToVisual(this).TransformPoint(new(_clock.ActualWidth / 2, 0)).X;
        double left = Math.Clamp(center - width / 2, 14, Math.Max(14, ActualWidth - width - 14));
        if (_pile.Width != width) _pile.Width = width;
        if (Math.Abs(_pile.Margin.Left - left) > 0.5) _pile.Margin = new(left, 6, 0, 18);
    }

    private void Land()
    {
        if (_hover || _focus || _pull != 0) _stay.Start(TimeSpan.FromMilliseconds(300));
        else Close();
    }

    public void Activated()
    {
        if (!_settled && !_settle.Runs) _settle.Start();
        Update();
    }

    public void Toggle()
    {
        if (_clock.Visibility != Visibility.Visible) return;
        if (_history is not null) _history.Hide();
        else if (_open) Close();
        else if (_items.Count == 0) History();
        else Expand();
    }

    private void History()
    {
        Close();
        var panel = _history = new ActivityPanel(_app);
        panel.Closed += (_, _) => _history = null;
        panel.ShowAt(_clock);
    }

    public void Expand()
    {
        if (_open || _items.Count == 0) return;
        _stay.Stop();
        _floating.Clear();
        _pressed = null;
        _pull = 0;
        _open = true;
        Refresh(true);
        _app.Activity.Look();
        _scroll.TabFocusNavigation = KeyboardNavigationMode.Cycle;
        _scroll.ChangeView(null, 0, null, true);
        DispatcherQueue.TryEnqueue(() => { if (_open && FocusManager.FindFirstFocusableElement(_cards) is Button first) first.Focus(FocusState.Programmatic); });
    }

    public bool Close()
    {
        if (Visibility == Visibility.Collapsed || _leaving) return false;
        _stay.Stop();
        if (_focus) _clock.Focus(FocusState.Programmatic);
        _open = _hover = _focus = false;
        _pull = 0;
        _pressed = null;
        _leaving = true;
        IsHitTestVisible = false;
        _scroll.TabFocusNavigation = KeyboardNavigationMode.Local;
        if (_cards.Children.Contains(_hour)) _cards.Children.Remove(_hour);
        Motion.Fade(_shade, 0, 0.18);
        foreach (var back in _backs) Motion.Fade(back, 0, 0.12);
        Motion.Down(_pile, -32, 0.3);
        Motion.Zoom(_scroll, 0.14, 0.32);
        Motion.Fade(_pile, 0, 0.32, () =>
        {
            _leaving = false;
            Visibility = Visibility.Collapsed;
            _floating.Clear();
            _rows.Clear();
            _cards.Children.Clear();
            Count();
        });
        return true;
    }

    public void Update()
    {
        bool ready = _settled && _app.First.Known && !_app.First.Covers;
        _items = _app.Activity.Notices(_app.Update);
        _clock.Visibility = _app.Store.Status.IsOpen ? Visibility.Visible : Visibility.Collapsed;
        bool showing = ready && _front();
        // The initial snapshot may arrive before first use has yielded the window.
        HashSet<string> fresh = ready ? [.. _app.Activity.Arrivals.Take(_items, Clock.Now, showing)] : [];
        _floating.IntersectWith(_items.Select(i => i.Key));
        if (!showing || _items.Count == 0) Close();
        else if (_open) Refresh(false);
        else if (fresh.Count > 0)
        {
            _floating.UnionWith(fresh);
            _stay.Start();
            Refresh(false);
            _rows.Values.First().Announce();
        }
        else if (!_leaving && _floating.Count > 0) Refresh(false);
        else if (!_leaving) Close();
        if (!_open && _floating.Count == 0) Count();
        if (fresh.Count > 0 && _app.Update.IsNews) _app.Update.Tell();
    }

    private void Count() => _clock.Show(_settled || _open ? [.. _items.Where(i => !_floating.Contains(i.Key))] : [], _open);

    private void Refresh(bool opening)
    {
        bool entering = _leaving || Visibility != Visibility.Visible;
        _leaving = false;
        Visibility = Visibility.Visible;
        IsHitTestVisible = true;
        _pile.ManipulationMode = _open ? ManipulationModes.System : ManipulationModes.TranslateY;
        _scroll.VerticalScrollMode = _open ? ScrollMode.Auto : ScrollMode.Disabled;
        var shown = _open ? _items : _items.Where(i => _floating.Contains(i.Key)).Take(3).ToList();
        for (int i = 0; i < _backs.Length; i++)
        {
            var back = _backs[i];
            back.Visibility = !_open && shown.Count > i + 1 ? Visibility.Visible : Visibility.Collapsed;
            if (back.Visibility == Visibility.Collapsed) continue;
            back.Background = NoticeCard.Paper.Mix(NoticeCard.Mark(shown[i + 1]).Color, 0.34, 0.3).Brush;
            Motion.Fade(back, 1, 0.15);
        }
        if (!_open) shown = [shown[0]];
        foreach (string gone in _rows.Keys.Except(shown.Select(i => i.Key)).ToArray())
        {
            _cards.Children.Remove(_rows[gone]);
            _rows.Remove(gone);
        }
        foreach (var (index, item) in shown.Index())
        {
            if (!_rows.TryGetValue(item.Key, out var card))
            {
                _rows.Add(item.Key, card = new(_app, this, item));
                _cards.Children.Insert(index, card);
                if (!opening && !entering) Motion.Fade(card, 1, 0.18, from: 0);
                continue;
            }
            card.Update(item);
            if (_cards.Children[index] == card) continue;
            _cards.Children.Remove(card);
            _cards.Children.Insert(index, card);
        }
        if (_open && !_cards.Children.Contains(_hour))
            _cards.Children.Add(_hour);
        if (opening)
        {
            _shade.Visibility = Visibility.Visible;
            Motion.Fade(_shade, 1, 0.22, from: 0);
            new Arrival([.. _cards.Children.Take(9)]).Play();
        }
        else if (!_open) _shade.Visibility = Visibility.Collapsed;
        if (entering || opening)
        {
            Motion.Fade(_pile, 1, 0.15, from: 0);
            Motion.Down(_pile, 0, 0.4, opening ? -30 : -88);
            Motion.Zoom(_scroll, 1, 0.38, opening ? 0.72 : 1);
        }
        Count();
    }
}
