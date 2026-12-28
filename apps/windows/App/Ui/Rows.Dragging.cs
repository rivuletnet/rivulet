using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace Rivulet.App;

/// <summary>
/// Dragging a row to another place. The row goes with the pointer, the others make room for it
/// as it passes them, and at an edge the list goes on. Escape, or anything else that ends it
/// before the row is let go, has every row back where it was. The system's own reordering is not
/// used: it takes no notice of Escape at times, and at others leaves rows on top of each other.
/// </summary>
public sealed partial class Rows<T>
{
    private const double Edge = 44, Slop = 5, Part = 0.18;

    /// <summary>A row over the others: what it says, and the ground it says it on.</summary>
    private sealed partial class Raised : Grid
    {
        public readonly Border Ground = new() { Style = Build.Style("Floating"), Shadow = new ThemeShadow(), Translation = new(0, 0, 24) };
        public readonly FrameworkElement Words;

        public Raised(FrameworkElement words, double wide, double high)
        {
            (Width, Height, Margin) = (wide + 2, high + 2, new(-1));
            (Words = words).Margin = new(1);
            Children.Add(Ground);
            Children.Add(words);
        }
    }

    private sealed class Held(Slot slot, int from, uint pointer, Raised shown, double high, double grip)
    {
        public readonly Slot Slot = slot;
        public readonly int From = from;
        public readonly uint Pointer = pointer;
        public readonly Raised Shown = shown;
        public readonly double High = high;
        /// <summary>How far under its top the row is held.</summary>
        public readonly double Grip = grip;
        public int To = from;
        public double Top;
        public long Seen = System.Diagnostics.Stopwatch.GetTimestamp();
    }

    /// <summary>A row that was let go, on its way to its place: over the others until it is there.</summary>
    private sealed class Landing(Slot slot, Raised shown, double from)
    {
        public readonly Slot Slot = slot;
        public readonly Raised Shown = shown;
        public readonly double From = from;
        public T Item = slot.Item;
        /// <summary>Its place, once it is taken from sight there.</summary>
        public UIElement? Row;
        /// <summary>Where its place is when that is not in sight: -1 above, 1 below.</summary>
        public int? Away;
        public double Past;
        public long Seen;
    }

    private readonly Canvas _over = new() { IsHitTestVisible = false };
    private Held? _held;
    private Landing? _landing;
    /// <summary>Where a row was pressed, until it is let go or dragged.</summary>
    private (Slot Slot, Pointer Pointer, Windows.Foundation.Point At)? _pressed;
    private double _y;
    private bool _wired;
    private UIElement? _keys;
    private Microsoft.UI.Input.InputActivationListener? _active;
    private KeyEventHandler? _escape;

    /// <summary>The user dragged a row to another place: which one, and where it is now.</summary>
    public event Action<T, int>? Moved;

    /// <summary>Which rows may be dragged; all when it is not set.</summary>
    public Func<T, bool>? CanMove { get; init; }

    /// <summary>The rows at the end that keep their place: none is dragged past them.</summary>
    public Func<T, bool>? Stays { get; init; }

    /// <summary>How an item looks while it is dragged, where that is not as it looks in the list.</summary>
    public Func<T, T>? Lifted { get; init; }

    /// <summary>Lets the user drag rows to other places.</summary>
    public bool Movable
    {
        get;
        set
        {
            if (value == field) return;
            field = value;
            if (!value)
            {
                _pressed = null;
                Release(false);
            }
            if (_wired || !value) return;
            _wired = true;
            View.AddHandler(PointerPressedEvent, new PointerEventHandler(Press), true);
            View.AddHandler(PointerMovedEvent, new PointerEventHandler(Pull), true);
            View.AddHandler(PointerReleasedEvent, new PointerEventHandler((_, e) =>
            {
                _pressed = null;
                if (_held is not { } held || held.Pointer != e.Pointer.PointerId) return;
                _y = e.GetCurrentPoint(View).Position.Y;
                Follow(held);
                Release(true);
            }), true);
            View.AddHandler(PointerCaptureLostEvent, new PointerEventHandler((_, e) =>
            {
                if (_held?.Pointer == e.Pointer.PointerId && ReferenceEquals(e.OriginalSource, View)) Release(false);
            }), true);
            View.PointerCanceled += (_, _) => _pressed = null;
            // A finger that moves scrolls the list; one that rests on a row first has the row.
            View.Holding += (_, e) =>
            {
                if (e.HoldingState != Microsoft.UI.Input.HoldingState.Started || _pressed is not { } pressed) return;
                View.CancelDirectManipulations();
                Container(e.OriginalSource as DependencyObject)?.DispatcherQueue.TryEnqueue(() => Lift(pressed.Slot, pressed.Pointer, pressed.At));
            };
            View.Unloaded += (_, _) =>
            {
                Release(false);
                Landed();
            };
        }
    }

    private void Press(object sender, PointerRoutedEventArgs e)
    {
        _pressed = null;
        if (!Movable || _held is not null || !e.GetCurrentPoint(View).Properties.IsLeftButtonPressed) return;
        // What can be pressed in a row is not a place to hold it by.
        for (var d = e.OriginalSource as DependencyObject; d is not null and not Microsoft.UI.Xaml.Controls.Primitives.SelectorItem; d = VisualTreeHelper.GetParent(d))
            if (d is Microsoft.UI.Xaml.Controls.Primitives.ButtonBase or TextBox) return;
        if (Container(e.OriginalSource as DependencyObject) is not { } row || View.ItemFromContainer(row) is not Slot slot || Passive?.Invoke(slot.Item) == true || Stays?.Invoke(slot.Item) == true) return;
        _pressed = (slot, e.Pointer, e.GetCurrentPoint(View).Position);
    }

    private void Pull(object sender, PointerRoutedEventArgs e)
    {
        var at = e.GetCurrentPoint(View).Position;
        if (_held is { } held)
        {
            if (held.Pointer != e.Pointer.PointerId) return;
            e.Handled = true;
            // Another button is no way to let go, and neither is one that came up unseen.
            if (e.GetCurrentPoint(View).Properties is { IsLeftButtonPressed: false } or { IsRightButtonPressed: true } or { IsMiddleButtonPressed: true })
            {
                Release(false);
                return;
            }
            _y = at.Y;
            Follow(held);
            return;
        }
        if (_pressed is not { } pressed || pressed.Pointer.PointerId != e.Pointer.PointerId || e.Pointer.PointerDeviceType == Microsoft.UI.Input.PointerDeviceType.Touch) return;
        if (!e.GetCurrentPoint(View).Properties.IsLeftButtonPressed)
        {
            _pressed = null;
            return;
        }
        if (Math.Abs(at.X - pressed.At.X) < Slop && Math.Abs(at.Y - pressed.At.Y) < Slop) return;
        _y = at.Y;
        Lift(pressed.Slot, pressed.Pointer, pressed.At);
    }

    private void Lift(Slot slot, Pointer pointer, Windows.Foundation.Point at)
    {
        _pressed = null;
        int from = _slots.IndexOf(slot);
        if (_held is not null || from < 0 || CanMove?.Invoke(slot.Item) == false || View.ContainerFromItem(slot) is not Microsoft.UI.Xaml.Controls.Control row || Span(slot) is not var (top, high) || !View.CapturePointer(pointer)) return;
        Landed();
        // Escape goes to where the keys are: in this window, whatever was pressed before.
        row.Focus(FocusState.Pointer);
        var shown = _make();
        shown.Show(Lifted?.Invoke(slot.Item) ?? slot.Item);
        var lifted = new Raised((FrameworkElement)(object)shown, row.ActualWidth, high);
        _over.Children.Add(lifted);
        _held = new(slot, from, pointer.PointerId, lifted, high, at.Y - top);
        if (_y == 0) _y = at.Y;
        row.Opacity = 0;
        _keys = XamlRoot.Content;
        _keys.AddHandler(PreviewKeyDownEvent, _escape = (_, e) =>
        {
            // Nothing else is done with the keys until the row is let go.
            e.Handled = true;
            if (e.Key == VirtualKey.Escape) Release(false);
        }, true);
        _active = Microsoft.UI.Input.InputActivationListener.GetForWindowId(XamlRoot.ContentIslandEnvironment.AppWindowId);
        _active.InputActivationChanged += Leave;
        CompositionTarget.Rendering += Tick;
        Follow(_held);
    }

    /// <summary>The window is no longer the one in use.</summary>
    private void Leave(Microsoft.UI.Input.InputActivationListener sender, Microsoft.UI.Input.InputActivationListenerActivationChangedEventArgs e)
    {
        if (sender.State == Microsoft.UI.Input.InputActivationState.Deactivated) Release(false);
    }

    private void Tick(object? sender, object e)
    {
        if (_held is not { } held || _scroll is not { } scroll) return;
        double seconds = Math.Min(0.05, System.Diagnostics.Stopwatch.GetElapsedTime(held.Seen).TotalSeconds);
        held.Seen = System.Diagnostics.Stopwatch.GetTimestamp();
        double past = _y < Edge ? _y - Edge : _y > View.ActualHeight - Edge ? _y - View.ActualHeight + Edge : 0;
        if (past != 0)
        {
            // The further it is over the edge the faster.
            double to = Math.Clamp(scroll.VerticalOffset + Math.Clamp(past / Edge, -2, 2) * 700 * seconds, 0, scroll.ScrollableHeight);
            if (Math.Abs(to - scroll.VerticalOffset) > 0.1) scroll.ChangeView(null, to, null, true);
        }
        Follow(held);
    }

    /// <summary>Has the row where the pointer is, and the others out of its way.</summary>
    private void Follow(Held held)
    {
        held.Top = Math.Clamp(_y - held.Grip, -held.High / 2, Math.Max(0, View.ActualHeight - held.High / 2));
        Canvas.SetTop(held.Shown, held.Top);
        double top = held.Top + (_scroll?.VerticalOffset ?? 0), bottom = top + held.High;
        int to = held.From;
        var drawn = Drawn();
        foreach (var (slot, row) in drawn)
        {
            int i = _slots.IndexOf(slot);
            double middle = row.ActualOffset.Y + row.ActualHeight / 2;
            if (i > held.From && bottom > middle && Stays?.Invoke(slot.Item) != true) to = Math.Max(to, i);
            else if (i < held.From && top < middle) to = Math.Min(to, i);
        }
        if (to == held.To) return;
        held.To = to;
        foreach (var (slot, row) in drawn) Motion.Down(row, Aside(_slots.IndexOf(slot)), Part);
    }

    /// <summary>How far a row goes to make room for the one that is dragged.</summary>
    private double Aside(int i) => _held is not { } held || i == held.From ? 0 : i > held.From && i <= held.To ? -held.High : i < held.From && i >= held.To ? held.High : 0;

    /// <summary>A row that comes on screen while another is dragged.</summary>
    private void Join(FrameworkElement row, Slot slot)
    {
        if (_landing?.Slot == slot) row.Opacity = 0;
        if (_held is null) return;
        Motion.Rest(row);
        Motion.Down(row, Aside(_slots.IndexOf(slot)), 0);
        if (slot == _held.Slot) row.Opacity = 0;
    }

    /// <summary>Lets the row go: in the place made for it, or back to where it was.</summary>
    private void Release(bool there)
    {
        if (_held is not { } held) return;
        CompositionTarget.Rendering -= Tick;
        _active!.InputActivationChanged -= Leave;
        _keys!.RemoveHandler(PreviewKeyDownEvent, _escape);
        int from = _slots.IndexOf(held.Slot), to = held.To;
        there = there && from == held.From && to != from;
        bool chosen = View.SelectedItem == held.Slot;
        Arrange(() =>
        {
            _held = null;
            _y = 0;
            _landing = new(held.Slot, held.Shown, held.Top);
            if (!there) return;
            _syncing = true;
            double offset = _scroll?.VerticalOffset ?? 0;
            _slots.Move(from, to);
            View.UpdateLayout();
            // The list would keep its first row in place, and move the one that was let go.
            if (_scroll is { } scroll && Math.Abs(scroll.VerticalOffset - offset) > 0.5) scroll.ChangeView(null, offset, null, true);
            if (chosen) View.SelectedItem = held.Slot;
            _syncing = false;
        });
        // The pointer it was held with is no longer over it, and never said so.
        if (View.ContainerFromItem(held.Slot) is Microsoft.UI.Xaml.Controls.Control row) VisualStateManager.GoToState(row, "Normal", false);
        if (Motion.IsOn && View.IsLoaded) CompositionTarget.Rendering += Land; else Landed();
        View.ReleasePointerCaptures();
        if (there) Moved?.Invoke(held.Slot.Item, to);
    }

    /// <summary>
    /// Brings the row that was let go to where its place is by now, on the ground it was dragged
    /// on. To a place that is not in sight it does not cross the others: it goes out that way.
    /// </summary>
    private void Land(object? sender, object e)
    {
        if (_landing is not { } landing) return;
        // A frame that took long has it arrive later, and not further on at once.
        if (landing.Seen != 0) landing.Past += Math.Min(0.03, System.Diagnostics.Stopwatch.GetElapsedTime(landing.Seen).TotalSeconds);
        landing.Seen = System.Diagnostics.Stopwatch.GetTimestamp();
        if (!ReferenceEquals(landing.Item, landing.Slot.Item) && _slots.Contains(landing.Slot))
        {
            landing.Item = landing.Slot.Item;
            ((IRow<T>)(object)landing.Shown.Words).Show(Lifted?.Invoke(landing.Item) ?? landing.Item);
        }
        var row = View.ContainerFromItem(landing.Slot) as UIElement;
        if (row != landing.Row)
        {
            if (landing.Row is { } other) other.Opacity = 1;
            landing.Row = row;
        }
        if (row is not null) row.Opacity = 0;
        var place = Span(landing.Slot);
        landing.Away ??= place is var (y, high) ? y + high <= 0 ? -1 : y >= View.ActualHeight ? 1 : 0
            : Drawn() is [var first, ..] && _slots.IndexOf(landing.Slot) < _slots.IndexOf(first.Slot) ? -1 : 1;
        double t = Math.Min(1, landing.Past / (landing.Away == 0 ? 0.24 : 0.2)), left = Math.Pow(1 - t, 3);
        if (landing.Away is not 0 and var way)
        {
            double half = landing.Shown.ActualHeight / 2;
            Canvas.SetTop(landing.Shown, Math.Clamp(landing.From + way.Value * 32 * (1 - left), -half, Math.Max(0, View.ActualHeight - half)));
            // What it says goes first: on a ground that is half gone it would be read with what is under it.
            landing.Shown.Words.Opacity = Math.Max(0, 1 - t / 0.4);
            landing.Shown.Ground.Opacity = Math.Min(1, (1 - t) / 0.6);
        }
        else if (place is var (to, tall))
        {
            Canvas.SetTop(landing.Shown, to + (landing.From - to) * left);
            // It may stand closer to what is written in its new place.
            landing.Shown.Height = tall + 2;
        }
        else t = 1;
        // Once there only the ground goes: what it says stays as it is until the row in the list says it.
        double gone = landing.Away == 0 && place is not null ? Math.Clamp((landing.Past - 0.24) / 0.1, 0, 1) : t;
        if (landing.Away == 0) landing.Shown.Ground.Opacity = 1 - gone;
        if (t == 1 && gone == 1) Landed();
    }

    /// <summary>The row is in its place.</summary>
    private void Landed()
    {
        if (_landing is not { } landing) return;
        CompositionTarget.Rendering -= Land;
        _landing = null;
        if (landing.Row is { } was) was.Opacity = 1;
        if (View.ContainerFromItem(landing.Slot) is UIElement row) row.Opacity = 1;
        _over.Children.Remove(landing.Shown);
    }
}
