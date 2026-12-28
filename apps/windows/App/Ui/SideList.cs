using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Rivulet.App;

/// <summary>What a view shows one of, in a column at its left, under headings.</summary>
public sealed partial class SideList<T> : Grid, IEnding where T : notnull
{
    private readonly ListView _view = new() { SelectionMode = ListViewSelectionMode.Single, ItemContainerTransitions = [] };
    private readonly Dictionary<T, ListViewItem> _rows = [];
    private T _value;
    private bool _marking, _fresh;

    public event Action<T>? Picked;
    /// <summary>The one that shows already was clicked, or Enter pressed on it.</summary>
    public event Action<T>? Again;

    public SideList(T value)
    {
        _value = value;
        _view.IsItemClickEnabled = true;
        // The click that picks one is told as a click too, before or after.
        _view.ItemClick += (_, e) => DispatcherQueue.TryEnqueue(() =>
        {
            if (!_fresh && _rows.GetValueOrDefault(_value) is { } shown && (ReferenceEquals(shown, e.ClickedItem) || ReferenceEquals(shown.Content, e.ClickedItem))) Again?.Invoke(_value);
            _fresh = false;
        });
        Children.Add(_view);
        _view.SelectionChanged += (_, _) =>
        {
            if (_marking) return;
            if (_view.SelectedItem is ListViewItem { Tag: T picked } && !Equals(picked, _value))
            {
                (_value, _fresh) = (picked, true);
                Picked?.Invoke(picked);
            }
            // Ctrl with a click takes the choice away; one is always shown.
            else Mark();
        };
    }

    public void Heading(string text) => _view.Items.Add(new ListViewItem
    {
        Style = Build.Style("SideHeading"), Content = Build.Text(text, 12, Theme.Caption, Build.Semibold), IsHitTestVisible = false, IsTabStop = false,
    });

    /// <param name="menu">Its context menu, made anew each time.</param>
    public void Add(T value, FrameworkElement row, Func<MenuFlyout>? menu = null)
    {
        if (!_rows.TryGetValue(value, out var item))
        {
            _rows[value] = item = new() { Style = Build.Style("SideItem"), Content = row, Tag = value };
            if (menu is not null) item.Menu(menu);
        }
        _view.Items.Add(item);
        if (Equals(value, _value)) Mark();
    }

    /// <summary>Gives the row that shows the focus, without the frame it wears while the keyboard moves it.</summary>
    public void Take() => _rows.GetValueOrDefault(_value)?.Focus(FocusState.Pointer);

    public void Call(T value, string name) => AutomationProperties.SetName(_rows[value], name);

    /// <summary>Lays the rows anew, in another order or with others among them. Scrolled down, the first on screen stays where it is.</summary>
    public void Lay(Action add)
    {
        var scroll = Build.Scroller(_view);
        double Top(UIElement row) => row.TransformToVisual(_view).TransformPoint(default).Y;
        var read = scroll is { VerticalOffset: > 0 } ? _view.Items.OfType<ListViewItem>().Where(i => i.ActualHeight > 0).Select(i => (Row: i, Top: Top(i))).FirstOrDefault(i => i.Top >= 0) : default;
        _marking = true;
        _view.Items.Clear();
        _marking = false;
        add();
        if (read.Row is null || !_view.Items.Contains(read.Row)) return;
        _view.UpdateLayout();
        if (Top(read.Row) - read.Top is var moved && Math.Abs(moved) > 0.5) scroll!.ChangeView(null, scroll.VerticalOffset + moved, null, true);
    }

    public T Value
    {
        get => _value;
        set
        {
            if (Equals(_value, value)) return;
            _value = value;
            Mark();
        }
    }

    public void End()
    {
        _marking = true;
        _view.SelectedItem = null;
    }

    private void Mark()
    {
        _marking = true;
        _view.SelectedItem = _rows.GetValueOrDefault(_value);
        _marking = false;
    }
}

/// <summary>A row of such a list: an icon, a name and how many there are.</summary>
public sealed partial class SideRow : Grid
{
    private readonly TextBlock _name = Build.Text(), _count = Build.Text("", 12, Theme.T3);

    public SideRow(Symbol symbol, string name)
    {
        _name.Text = name;
        Children.Add(Build.Columns("18,*,auto", 10, symbol.View(symbol.Beside(15), Theme.T2), _name, _count));
    }

    public ulong Count { set => _count.Text = value > 0 ? Format.Count(value) : ""; }
}
