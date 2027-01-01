using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Rivulet.App;

/// <summary>
/// What shows beside a list of the thing chosen in it: a title, a form, and under it what to do
/// with the changes, which comes only with them.
/// </summary>
public abstract partial class EditorPanel : Grid
{
    private const double BarHeight = 56;

    private readonly TextBlock _title = Build.Text("", 17, null, Build.Semibold).Whole(), _said = Build.Text("", 12.5, Theme.Caption).Whole();
    private readonly StackPanel _note = Build.Row(6);
    private readonly Grid _body = new();
    private readonly ScrollViewer _scroll;
    private readonly Grid _bar = new() { Height = 0 };
    private readonly Button _shut, _back;
    private readonly ProgressRing _busy = new() { Width = 16, Height = 16, MinWidth = 0, MinHeight = 0, IsActive = false };
    private readonly Button _drop = new() { Content = L.Get("DonTSave"), Height = 32, Padding = new(14, 0, 14, 0) }, _keep = new() { Height = 32, Padding = new(16, 0, 16, 0), Style = Build.Style("AccentButtonStyle") },
        _more = new() { Height = 32, Width = 30, Padding = new(0), Style = Build.Style("AccentButtonStyle"), Content = Symbol.Expand.View(9, Theme.OnAccent) };

    protected EditorPanel(Action close)
    {
        RowDefinitions.Add(new() { Height = GridLength.Auto });
        RowDefinitions.Add(new());
        RowDefinitions.Add(new() { Height = GridLength.Auto });
        _shut = Build.IconButton(Symbol.Close, L.Get("Close"), close, 12, 30);
        _back = Build.IconButton(Symbol.Back, L.Get("Back"), close, 14, 34);
        _back.Margin = new(-6, 0, 6, 0);
        Whole = false;
        var head = Build.Columns("auto,*,auto", 0, _back.Align(HorizontalAlignment.Left, VerticalAlignment.Top), Build.Column(1, _title, _note), _shut.Align(HorizontalAlignment.Right, VerticalAlignment.Top).Margin(8, 0, 0, 0));
        head.Margin = new(18, 12, 12, 10);
        // What scrolls goes out at the panel's edge, and its bar opens in the margin, over nothing.
        _body.Margin = new(18, 2, 18, 18);
        _scroll = new() { Content = _body, VerticalScrollBarVisibility = ScrollBarVisibility.Auto };
        // At the end of a line End would go on to the end of the form, and leave the line behind.
        _body.KeyDown += (_, e) => e.Handled |= e.OriginalSource is TextBox && e.Key is (Windows.System.VirtualKey.Home or Windows.System.VirtualKey.End);
        _keep.Click += (_, _) =>
        {
            Stay();
            Keep();
        };
        _drop.Click += (_, _) =>
        {
            Stay();
            GiveUp();
        };
        _more.Click += (_, _) =>
        {
            var menu = new MenuFlyout { Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.TopEdgeAlignedRight };
            foreach (var item in Ways()) menu.Items.Add(item);
            menu.Closed += (_, _) => DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, () =>
            {
                if (!_more.IsEnabled || _bar.Height == 0) Stay();
            });
            menu.ShowAt(_more);
        };
        _more.Named(L.Get("MoreSaveOptions"));
        var keep = Build.Row(1, _keep, _more);
        var row = Build.Columns("*,auto,auto,auto", 8, _said, _busy, _drop, keep);
        (row.Height, row.VerticalAlignment, row.BorderBrush, row.BorderThickness, row.Padding) = (BarHeight, VerticalAlignment.Top, Theme.Line.Brush, new(0, 1, 0, 0), new(18, 0, 14, 0));
        _bar.Children.Add(row);
        Children.Add(head);
        Children.Add(_scroll.At(row: 1));
        Children.Add(_bar.At(row: 2));
        KeyboardAccelerators.Add(Build.Key(Windows.System.VirtualKey.S, Windows.System.VirtualKeyModifiers.Control, () => { if (_keep.IsEnabled && _bar.Height > 0) Keep(); }));
        KeyboardAcceleratorPlacementMode = Microsoft.UI.Xaml.Input.KeyboardAcceleratorPlacementMode.Hidden;
    }

    /// <summary>Whether it has the place of the list: then it leads back there.</summary>
    public bool Whole
    {
        get;
        set
        {
            field = value;
            (_back.Visibility, _shut.Visibility) = value ? (Visibility.Visible, Visibility.Collapsed) : (Visibility.Collapsed, Visibility.Visible);
        }
    }

    /// <summary>Takes the keys, with nothing to fill in yet. The bar goes when it is pressed, and those it had stay in the panel.</summary>
    public void Stay() => (Whole ? _back : _shut).Focus(FocusState.Pointer);

    /// <summary>Puts the form in, or the same one made anew.</summary>
    protected void Put(UIElement form)
    {
        _body.Children.Clear();
        _body.Children.Add(form);
    }

    protected void Title(string text, params UIElement[] note)
    {
        _title.Text = text;
        AutomationProperties.SetName(this, text);
        _note.Children.Clear();
        foreach (var part in note) _note.Children.Add(part);
        _note.Visibility = note.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    /// <summary>What the bar at the foot offers.</summary>
    /// <param name="Keep">What saving is called; null while there is only something to say.</param>
    /// <param name="Drop">Whether there are changes to give up.</param>
    protected sealed record Offer(string? Keep, bool Able, bool Drop, bool Busy, string? Said, Tint? Tint = null, bool Ways = false);

    /// <param name="offer">Null when nothing is changed.</param>
    protected void Bar(Offer? offer)
    {
        // It leaves as it stood.
        if (offer is { } o)
        {
            _said.Text = o.Said ?? "";
            _said.Foreground = (o.Tint ?? Theme.Caption).Brush;
            _busy.IsActive = o.Busy;
            _busy.Visibility = o.Busy ? Visibility.Visible : Visibility.Collapsed;
            _drop.Visibility = o.Drop ? Visibility.Visible : Visibility.Collapsed;
            _drop.IsEnabled = !o.Busy;
            _keep.Visibility = o.Keep is null ? Visibility.Collapsed : Visibility.Visible;
            if (o.Keep is { } keep) _keep.Content = keep;
            _keep.IsEnabled = _more.IsEnabled = o.Able && !o.Busy;
            _more.Visibility = o is { Ways: true, Keep: not null } ? Visibility.Visible : Visibility.Collapsed;
            _keep.CornerRadius = o.Ways ? new(4, 0, 0, 4) : new(4);
            _more.CornerRadius = new(0, 4, 4, 0);
        }
        // What is on its way in is not changed meanwhile; graying it all out would flicker.
        _body.IsHitTestVisible = offer?.Busy != true;
        Motion.Height(_bar, offer is null ? 0 : BarHeight, 0.2);
    }

    protected virtual void Keep() { }
    protected virtual void GiveUp() { }
    /// <summary>The other ways to save.</summary>
    protected virtual IEnumerable<MenuFlyoutItem> Ways() => [];

    /// <summary>What it is about changed.</summary>
    public abstract void Fill();

    /// <summary>Gives the first thing to fill in the keys.</summary>
    public void Take()
    {
        if (Microsoft.UI.Xaml.Input.FocusManager.FindFirstFocusableElement(_body) is Microsoft.UI.Xaml.Controls.Control first) first.Focus(FocusState.Programmatic);
    }
}

/// <summary>
/// The place beside a list where such a panel comes in. The list makes room for it as it comes:
/// both go by one measure, so that they never lie over each other. Where that is too narrow for
/// both, the panel has the list's place, and what stands above the list goes with it. What takes
/// the place of something else is there in the frame in which that goes: none is left empty.
/// </summary>
public sealed partial class Beside : Grid
{
    private const double Slide = 0.24, Gap = 12;
    private const double Narrow = 750;

    private readonly FrameworkElement _list, _above;
    private readonly Border _place = new() { HorizontalAlignment = HorizontalAlignment.Right, Visibility = Visibility.Collapsed };
    private readonly TranslateTransform _shift = new();
    private readonly Grid _inside = new();
    private object? _key;
    private bool? _over;
    private double _room;

    /// <summary>How far the panel is in: 0 is away, 1 is there.</summary>
    private double _in;
    private double _from, _to, _past;
    private long _seen;
    private bool _going;

    public EditorPanel? Panel { get; private set; }

    /// <summary>How much of the page's right side it takes.</summary>
    public double Room => _key is null || Over ? 0 : Side + Gap;

    /// <summary><see cref="Room"/> is another.</summary>
    public event Action? Shifted;

    private bool Over => ActualWidth < Narrow;
    private double Side => Math.Min(420, Math.Max(322, Math.Round(ActualWidth * 0.43)));

    /// <param name="above">What stands above the list and is about it.</param>
    public Beside(FrameworkElement list, FrameworkElement above)
    {
        (_list, _above) = (list, above);
        _list.HorizontalAlignment = HorizontalAlignment.Left;
        _place.Child = _inside;
        _place.RenderTransform = _shift;
        Children.Add(_list);
        Children.Add(_place);
        SizeChanged += (_, _) => Lay();
        Unloaded += (_, _) => Arrive();
    }

    /// <summary>Puts all where it is at this point of the way.</summary>
    private void Lay()
    {
        if (ActualWidth == 0) return;
        bool over = Over;
        if (over != _over)
        {
            _over = over;
            _place.Style = over ? null : Build.Style("Card");
            _place.Margin = over ? new(0) : new(0, Gap, Gap, Gap);
            if (Panel is { } panel) panel.Whole = over;
        }
        double side = Side;
        bool covered = over && _to == 1;
        _place.Width = over ? ActualWidth : side;
        // The second of two quick clicks is still for the list, and not for what comes under the pointer.
        _inside.IsHitTestVisible = _in == 1 && _to == 1;
        _place.Visibility = covered || !over && (_in > 0 || _to > 0) ? Visibility.Visible : Visibility.Collapsed;
        _shift.X = (over ? 28 : side + Gap) * (1 - _in);
        _list.Width = over ? ActualWidth : ActualWidth - (side + Gap) * _in;
        if (covered && _list.Visibility == Visibility.Visible && Holds(_list)) Panel?.Stay();
        _list.Visibility = _above.Visibility = covered ? Visibility.Collapsed : Visibility.Visible;
        if (Room == _room) return;
        _room = Room;
        Shifted?.Invoke();
    }

    private bool Holds(DependencyObject part)
    {
        var at = XamlRoot is { } root ? Microsoft.UI.Xaml.Input.FocusManager.GetFocusedElement(root) as DependencyObject : null;
        while (at is not null && at != part) at = VisualTreeHelper.GetParent(at);
        return at is not null;
    }

    private void Go(double to)
    {
        (_from, _to, _past, _seen) = (_in, to, 0, 0);
        if (!Motion.IsOn || !IsLoaded || _in == to)
        {
            Arrive();
            return;
        }
        Lay();
        if (_going) return;
        _going = true;
        CompositionTarget.Rendering += Step;
    }

    private void Step(object? sender, object e)
    {
        // The frame the panel is made in takes long: the way begins after it, and none is left out.
        if (_seen != 0) _past += Math.Min(0.03, System.Diagnostics.Stopwatch.GetElapsedTime(_seen).TotalSeconds);
        _seen = System.Diagnostics.Stopwatch.GetTimestamp();
        if (_past >= Slide)
        {
            Arrive();
            return;
        }
        _in = _to + (_from - _to) * Math.Pow(1 - _past / Slide, 3);
        Lay();
    }

    private void Arrive()
    {
        if (_going) CompositionTarget.Rendering -= Step;
        _going = false;
        _in = _to;
        if (_to == 0)
        {
            _inside.Children.Clear();
            Panel = null;
        }
        Lay();
    }

    /// <param name="key">What the panel is about; another one takes its place there. Null for none.</param>
    public void Show(object? key, Func<EditorPanel> make)
    {
        if (ReferenceEquals(key, _key))
        {
            if (key is not null) Panel!.Fill();
            return;
        }
        _key = key;
        if (key is null)
        {
            // It leaves with what was in it.
            Go(0);
            return;
        }
        Panel = make();
        Panel.Whole = Over;
        Panel.Fill();
        // One for the other, in the same frame and on the same ground.
        _inside.Children.Clear();
        _inside.Children.Add(Panel);
        Go(1);
    }
}
