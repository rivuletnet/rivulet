using System.Collections.ObjectModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Rivulet.App;

/// <summary>A row that can show one item after another.</summary>
public interface IRow<in T>
{
    void Show(T item);
}

/// <summary>Where a list gets its new rows, if it goes along with them.</summary>
public enum NewRows { Anywhere, First, Last }

/// <summary>
/// A list or grid that makes only the rows on screen, whatever its length. Rows keep their
/// place, their focus and the selection while the items' figures change. The one being read
/// stays where it is on the screen, whatever comes or goes around it: the chosen one, else the
/// one under the pointer, else the first.
/// </summary>
public sealed partial class Rows<T> : Grid, IEnding where T : class
{
    private sealed class Slot(string key, T item)
    {
        public readonly string Key = key;
        public T Item = item;
        public IRow<T>? Row;

        /// <summary>What a screen reader says for the row.</summary>
        public override string ToString() => Row is DependencyObject row ? Microsoft.UI.Xaml.Automation.AutomationProperties.GetName(row) : "";
    }

    private readonly Func<IRow<T>> _make;
    private readonly Func<T, string> _key;
    private readonly ObservableCollection<Slot> _slots = [];
    private readonly NewRows _new;
    private readonly ListFollow _follow;
    private ScrollViewer? _scroll;
    /// <summary>The program changes the rows or their place; the user scrolls.</summary>
    private bool _syncing, _placing, _moving;
    private double? _pointer;

    public ListViewBase View { get; }

    /// <summary>Whether the list goes along with its new rows. Scrolled away from them it does not.</summary>
    public bool Following => _follow.On;
    /// <summary>The user scrolled away from the new rows, or came back to them.</summary>
    public event Action? Turned;

    /// <summary>A row was clicked, or Enter pressed on it.</summary>
    public event Action<T>? Clicked;
    /// <summary>The selection moved, by the user.</summary>
    public event Action? Selected;

    public Rows(Func<IRow<T>> make, Func<T, string> key, bool tiles = false, ListViewSelectionMode selection = ListViewSelectionMode.None, NewRows news = NewRows.Anywhere)
    {
        (_make, _key, _new, _follow) = (make, key, news, new(end: news == NewRows.Last));
        View = tiles ? new GridView() : new ListView();
        View.ItemTemplate = (DataTemplate)Application.Current.Resources["RowHost"];
        View.ItemContainerStyle = Build.Style(tiles ? "TileItem" : "RowItem");
        View.SelectionMode = selection;
        View.IsItemClickEnabled = true;
        View.ItemsSource = _slots;
        View.ItemContainerTransitions = [];
        View.ContainerContentChanging += (_, e) =>
        {
            if (e.Item is not Slot slot) return;
            if (e.InRecycleQueue)
            {
                slot.Row = null;
                if (_gliding || _held is not null) Motion.Rest(e.ItemContainer);
                return;
            }
            var host = (ContentControl)e.ItemContainer.ContentTemplateRoot;
            var row = host.Content as IRow<T>;
            if (row is null) host.Content = row = _make();
            slot.Row = row;
            row.Show(slot.Item);
            if (Passive is { } passive) Dress(e.ItemContainer, passive(slot.Item));
            Join(e.ItemContainer, slot);
            e.Handled = true;
        };
        View.ItemClick += (_, e) => Clicked?.Invoke(((Slot)e.ClickedItem).Item);
        View.SelectionChanged += (_, _) =>
        {
            if (!_syncing) Selected?.Invoke();
        };
        View.Loaded += (_, _) =>
        {
            Watch();
            // Two screens of rows on either side would be laid out again in each frame that changes the width.
            if (View.ItemsPanelRoot is ItemsStackPanel panel) panel.CacheLength = 1;
        };
        void Point(object sender, Microsoft.UI.Xaml.Input.PointerRoutedEventArgs e) => _pointer = e.GetCurrentPoint(View).Position.Y;
        PointerEntered += Point;
        PointerMoved += Point;
        PointerExited += (_, _) => _pointer = null;
        // What opens over or under the list does not cover the row it is of.
        View.SizeChanged += (_, e) =>
        {
            if (e.NewSize.Height >= e.PreviousSize.Height) return;
            foreach (object? row in new[] { View.SelectedItem, _shown }) if (row is Slot slot && Span(slot) is var (top, height) && top >= 0 && top < e.PreviousSize.Height && top + height > e.NewSize.Height) View.ScrollIntoView(slot);
        };
        Children.Add(View);
        Children.Add(_over);
    }

    /// <summary>Which rows are nothing to choose or to drag: they take no light from the pointer, and the arrow keys pass over them.</summary>
    public Func<T, bool>? Passive
    {
        get;
        init
        {
            field = value;
            View.PreviewKeyDown += Step;
        }
    }

    private static void Dress(Microsoft.UI.Xaml.Controls.Primitives.SelectorItem container, bool passive)
    {
        container.IsTabStop = !passive;
        if (VisualTreeHelper.GetChildrenCount(container) > 0 && VisualTreeHelper.GetChild(container, 0) is Microsoft.UI.Xaml.Controls.Primitives.ListViewItemPresenter shown)
            shown.PointerOverBackground = shown.PressedBackground = (passive ? Theme.T1.Fade(0) : Theme.Hover).Brush;
    }

    private void Step(object sender, Microsoft.UI.Xaml.Input.KeyRoutedEventArgs e)
    {
        if (e.OriginalSource is TextBox || Build.Down(Windows.System.VirtualKey.Shift) || Build.Down(Windows.System.VirtualKey.Control) || Build.Down(Windows.System.VirtualKey.Menu)) return;
        int now = Container(e.OriginalSource as DependencyObject) is { } row && View.ItemFromContainer(row) is Slot focused ? _slots.IndexOf(focused) : -1;
        IEnumerable<int>? ways = e.Key switch
        {
            Windows.System.VirtualKey.Up => Enumerable.Range(0, Math.Max(0, now)).Reverse(), Windows.System.VirtualKey.Down => Enumerable.Range(now + 1, _slots.Count - now - 1),
            Windows.System.VirtualKey.Home => Enumerable.Range(0, _slots.Count), Windows.System.VirtualKey.End => Enumerable.Range(0, _slots.Count).Reverse(), _ => null,
        };
        if (ways is null) return;
        e.Handled = true;
        if (ways.Select(i => _slots[i]).FirstOrDefault(s => !Passive!(s.Item)) is not { } next) return;
        View.SelectedItem = next;
        Take(next.Key);
    }

    /// <summary>Gives a row the keys; framed, when they were what brought it about.</summary>
    public void Take(string key, FocusState by = FocusState.Keyboard)
    {
        if (_slots.FirstOrDefault(s => s.Key == key) is not { } slot) return;
        View.ScrollIntoView(slot);
        View.UpdateLayout();
        (View.ContainerFromItem(slot) as Microsoft.UI.Xaml.Controls.Control)?.Focus(by);
    }

    private bool _gliding;

    /// <summary>
    /// Changes the rows, and lets those that stay go from where they were seen to where they are
    /// then, also when they were on their way. What is new comes up in its place, and so does what
    /// would have to pass through others: words that cross are not to be read.
    /// </summary>
    public void Glide(Action change)
    {
        if (_held is null)
        {
            Arrange(change);
            return;
        }
        // Figures change under a row that is dragged; the rows do not.
        List<Slot> were = [.. _slots];
        change();
        if (!were.SequenceEqual(_slots)) Release(false);
    }

    private List<(Slot Slot, FrameworkElement Row)> Drawn() => View.ItemsPanelRoot is not { } panel ? [] :
        [.. panel.Children.OfType<FrameworkElement>().Select(c => (Slot: View.ItemFromContainer(c) as Slot, Row: c)).Where(x => x.Slot is not null).Select(x => (x.Slot!, x.Row)).OrderBy(x => x.Row.ActualOffset.Y)];

    private void Arrange(Action change)
    {
        var were = new Dictionary<string, double>();
        var had = _slots.Select((s, i) => (s.Key, i)).ToDictionary(s => s.Key, s => s.i);
        double offset = _scroll?.VerticalOffset ?? 0;
        foreach (var (slot, row) in Drawn()) were[slot.Key] = row.ActualOffset.Y - offset + Motion.Off(row);
        change();
        if (were.Count == 0) return;
        View.UpdateLayout();
        // Another list altogether is not the old one rearranged.
        if (!Motion.IsOn || _slots.Count(s => had.ContainsKey(s.Key)) * 2 < had.Count)
        {
            foreach (var (_, row) in Drawn()) Motion.Down(row, 0, 0);
            return;
        }
        _gliding = true;
        double moved = 0;
        offset = _scroll?.VerticalOffset ?? 0;
        var drawn = Drawn();
        // The one that was let go is over them all, and passes nothing.
        List<Slot> old = [.. drawn.Select(d => d.Slot).Where(s => s != _landing?.Slot && had.ContainsKey(s.Key))];
        var kept = Sequence.Kept([.. old.Select(s => had[s.Key])]);
        var crossing = old.Where((_, i) => !kept.Contains(i)).ToHashSet();
        foreach (var (slot, row) in drawn)
        {
            // The one that was let go is on its way over them.
            if (slot == _landing?.Slot)
            {
                Motion.Down(row, 0, 0);
                continue;
            }
            double now = row.ActualOffset.Y - offset;
            if (crossing.Contains(slot) || !had.ContainsKey(slot.Key))
            {
                Motion.Down(row, 0, 0);
                Motion.Appear(row, 0.24);
            }
            else if (were.TryGetValue(slot.Key, out double was))
            {
                moved = was - now;
                if (Math.Abs(moved) > 0.5) Motion.Down(row, 0, 0.24, moved); else Motion.Down(row, 0, 0);
            }
            // It was past the edge, and comes in with the one before it.
            else if (Math.Abs(moved) > 0.5) Motion.Down(row, 0, 0.24, moved);
        }
    }

    private void Watch()
    {
        if (_scroll is not null || Build.Scroller(View) is not { } scroll) return;
        _scroll = scroll;
        scroll.ViewChanging += (_, e) =>
        {
            if (!_placing) Go(e.FinalView.VerticalOffset, false);
        };
        scroll.ViewChanged += (_, e) =>
        {
            _moving = e.IsIntermediate;
            if (!_placing) Go(scroll.VerticalOffset, !e.IsIntermediate);
        };
        void Go(double offset, bool arrived)
        {
            if (_follow.Moved(offset, scroll.ScrollableHeight, arrived)) Turned?.Invoke();
        }
        // It was put to where it stood before this could hear of it.
        if (_new == NewRows.First && scroll.VerticalOffset > 0) Go(scroll.VerticalOffset, true);
    }

    public IReadOnlyList<T> Items => [.. _slots.Select(s => s.Item)];
    public T? Current => (View.SelectedItem as Slot)?.Item;
    public IReadOnlyList<T> Chosen => [.. View.SelectedItems.OfType<Slot>().Select(s => s.Item)];

    public void Select(string? key)
    {
        _syncing = true;
        var slot = key is null ? null : _slots.FirstOrDefault(s => s.Key == key);
        if (View.SelectedItem != slot || View.SelectionMode == ListViewSelectionMode.Extended && View.SelectedItems.Count > 1) View.SelectedItem = slot;
        _syncing = false;
    }

    public void End() => Select(null);

    /// <summary>Chooses several.</summary>
    public void SelectAll(IReadOnlyCollection<string> keys)
    {
        _syncing = true;
        View.SelectedItem = null;
        foreach (var slot in _slots.Where(s => keys.Contains(s.Key))) View.SelectedItems.Add(slot);
        _syncing = false;
    }

    /// <summary>What draws an item, while it is on screen.</summary>
    public IRow<T>? RowOf(string key) => _slots.FirstOrDefault(s => s.Key == key)?.Row;

    /// <summary>Goes along with the new rows from now on, or stays.</summary>
    public void Follow(bool on)
    {
        if (_follow.Set(on)) Turned?.Invoke();
    }

    /// <summary>Goes along again if the list stands where its new rows come.</summary>
    public void Settle()
    {
        if (_scroll is { } scroll && (_new == NewRows.Last ? scroll.ScrollableHeight - scroll.VerticalOffset : scroll.VerticalOffset) < 1) Follow(true);
    }

    /// <summary>Brings a row on screen, as little as it takes.</summary>
    /// <param name="clear">Also of what is said at the foot of the page.</param>
    public void Reveal(string key, bool clear = false)
    {
        if (_slots.FirstOrDefault(s => s.Key == key) is not { } slot) return;
        _shown = slot;
        Move(() =>
        {
            View.ScrollIntoView(slot);
            if (!clear || _scroll is not { } scroll) return;
            View.UpdateLayout();
            if (Span(slot) is var (top, height) && top + height + Foot - View.ActualHeight is > 0 and var under) scroll.ChangeView(null, scroll.VerticalOffset + under, null, true);
        });
    }

    /// <summary>The room left under the last row, for what is said there not to lie on it.</summary>
    public double Foot
    {
        get;
        init
        {
            field = value;
            View.Footer = new Border { Height = value };
        }
    }

    /// <summary>The row that was brought on screen last.</summary>
    private Slot? _shown;

    /// <summary>Brings a row to the middle, with what stands before and after it, unless it is on screen.</summary>
    public void Center(string key)
    {
        if (_slots.FirstOrDefault(s => s.Key == key) is not { } slot || _scroll is not { } scroll) return;
        if (Span(slot) is var (top, height) && top >= 0 && top + height <= scroll.ViewportHeight) return;
        Stand(slot, Math.Max(0, (scroll.ViewportHeight - (Span(slot)?.Height ?? 30)) / 2));
    }

    public void ToStart()
    {
        _follow.Set(_new != NewRows.Last);
        if (_slots.Count > 0) Move(() => View.ScrollIntoView(_slots[0]));
    }

    public void ToEnd()
    {
        _follow.Set(_new != NewRows.First);
        if (_slots.Count > 0) Move(() => View.ScrollIntoView(_slots[^1]));
    }

    /// <summary>The row being read, and how far below the top of the list it is.</summary>
    public (T Item, double Top)? Reading => Read(_ => true) is var (slot, top) ? (slot.Item, top) : null;

    /// <summary>Puts a row as far below the top of the list as it was.</summary>
    public void Stand(string key, double top)
    {
        if (_slots.FirstOrDefault(s => s.Key == key) is { } slot) Stand(slot, top);
    }

    private void Stand(Slot slot, double top)
    {
        if (_scroll is not { } scroll) return;
        Move(() =>
        {
            // Where the changed rows put it.
            View.UpdateLayout();
            if (Span(slot) is null)
            {
                View.ScrollIntoView(slot, ScrollIntoViewAlignment.Leading);
                View.UpdateLayout();
            }
            if (Span(slot) is var (now, _) && Math.Abs(now - top) > 0.5) scroll.ChangeView(null, scroll.VerticalOffset + now - top, null, true);
        });
    }

    /// <summary>Moves the list by the program's will, all of it before anything is drawn.</summary>
    private void Move(Action move)
    {
        _placing = true;
        move();
        View.UpdateLayout();
        if (_scroll is { } scroll) _follow.Placed(scroll.VerticalOffset);
        _placing = false;
    }

    /// <summary>Where a row is in the list's view, if it is drawn.</summary>
    private (double Top, double Height)? Span(Slot slot) => View.ContainerFromItem(slot) is FrameworkElement { ActualHeight: > 0 } row
        ? (row.TransformToVisual(View).TransformPoint(default).Y - Motion.Off(row), row.ActualHeight) : null;

    private (Slot Slot, double Top)? Read(Func<Slot, bool> stays)
    {
        if (_scroll is not { } scroll || View.ItemsPanelRoot is not { } panel) return null;
        var shown = panel.Children.OfType<FrameworkElement>().Select(c => (Slot: View.ItemFromContainer(c) as Slot, Container: c))
            .Where(x => x.Slot is not null && stays(x.Slot)).Select(x => (Slot: x.Slot!, Top: x.Container.TransformToVisual(View).TransformPoint(default).Y, Height: x.Container.ActualHeight))
            .Where(x => x.Top + x.Height > 0 && x.Top < scroll.ViewportHeight).OrderBy(x => x.Top).ToList();
        if (shown.Count == 0) return null;
        var read = shown.FirstOrDefault(x => ReferenceEquals(x.Slot, View.SelectedItem));
        if (read.Slot is null && _pointer is { } y) read = shown.FirstOrDefault(x => x.Top <= y && y < x.Top + x.Height);
        if (read.Slot is null) read = shown.FirstOrDefault(x => x.Top >= 0);
        if (read.Slot is null) read = shown[0];
        return (read.Slot, read.Top);
    }

    /// <summary>Where a row is drawn, if it is.</summary>
    public FrameworkElement? Place(string key) => _slots.FirstOrDefault(s => s.Key == key) is { } slot ? View.ContainerFromItem(slot) as FrameworkElement : null;

    /// <summary>The item whose row the element belongs to, for a menu opened over it; null for the empty space below the rows.</summary>
    public T? ItemOf(object? source) => Container(source as DependencyObject) is { } row && View.ItemFromContainer(row) is Slot slot ? slot.Item : null;

    private static DependencyObject? Container(DependencyObject? d)
    {
        while (d is not null and not Microsoft.UI.Xaml.Controls.Primitives.SelectorItem) d = VisualTreeHelper.GetParent(d);
        return d;
    }

    /// <summary>
    /// Shows the items, moving, adding and dropping only the rows that changed. Lists that
    /// differ in most places are set anew.
    /// </summary>
    /// <param name="still">The one being read stays where it is even in a list that goes along with its new rows.</param>
    public void Show(IReadOnlyList<T> items, bool still = false)
    {
        var keys = new HashSet<string>(items.Count);
        foreach (var item in items) keys.Add(_key(item));
        bool along = _new != NewRows.Anywhere && Following && !still;
        var read = along || _new == NewRows.Anywhere || _moving ? null : Read(s => keys.Contains(s.Key));
        string? selected = (View.SelectedItem as Slot)?.Key;
        _syncing = true;
        for (int i = _slots.Count - 1; i >= 0; i--)
            if (!keys.Contains(_slots[i].Key)) _slots.RemoveAt(i);
        var at = new Dictionary<string, Slot>(_slots.Count);
        foreach (var slot in _slots) at.TryAdd(slot.Key, slot);
        for (int i = 0; i < items.Count; i++)
        {
            string key = _key(items[i]);
            if (i < _slots.Count && _slots[i].Key == key) Put(_slots[i], items[i]);
            else if (at.TryGetValue(key, out var slot) && _slots.IndexOf(slot) is var from && from > i)
            {
                Put(slot, items[i]);
                _slots.Move(from, i);
            }
            else _slots.Insert(i, new(key, items[i]));
        }
        while (_slots.Count > items.Count) _slots.RemoveAt(_slots.Count - 1);
        if (selected is not null && View.SelectedItem is null && _slots.FirstOrDefault(s => s.Key == selected) is { } again) View.SelectedItem = again;
        _syncing = false;
        if (along && _new == NewRows.Last) ToEnd();
        else if (along) ToStart();
        else if (read is var (stays, top)) Stand(stays, top);
    }

    private static void Put(Slot slot, T item)
    {
        if (Equals(slot.Item, item)) return;
        slot.Item = item;
        slot.Row?.Show(item);
    }

    /// <summary>Draws the rows on screen again, for figures that are not part of the items.</summary>
    public void Refresh()
    {
        foreach (var slot in _slots) slot.Row?.Show(slot.Item);
    }
}
