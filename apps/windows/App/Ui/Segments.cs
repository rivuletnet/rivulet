using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Media;

namespace Rivulet.App;

/// <summary>One of a few views of the same thing, side by side.</summary>
public sealed partial class Segments<T> : Grid where T : notnull
{
    private readonly SelectorBar _bar = new();
    private readonly List<(T Value, SelectorBarItem Item)> _items = [];
    private readonly Dictionary<T, (int Start, int Length, bool Alarm)> _counts = [];
    private T _value;
    private bool _marking;

    public event Action<T>? Picked;

    public Segments(string name, IEnumerable<(T Value, string Label)> options, T value)
    {
        _value = value;
        HorizontalAlignment = HorizontalAlignment.Left;
        VerticalAlignment = VerticalAlignment.Center;
        _bar.Padding = new(0);
        // The bar is as high as the scroll view of its labels. When the display's scale goes down, that view can still go by the
        // old size of the labels: its scroll bars show, make it higher, are not needed then and go, and layout never ends.
        _bar.Resources[typeof(ScrollView)] = new Style(typeof(ScrollView))
        {
            Setters =
            {
                new Setter(ScrollView.HorizontalScrollBarVisibilityProperty, ScrollingScrollBarVisibility.Hidden),
                new Setter(ScrollView.VerticalScrollBarVisibilityProperty, ScrollingScrollBarVisibility.Hidden),
            },
        };
        AutomationProperties.SetName(_bar, name);
        // Windows never lets go of such a bar once it was shown, nor of anything its handlers hold: a whole page.
        var here = new WeakReference<Segments<T>>(this);
        foreach (var (v, label) in options)
        {
            var item = new SelectorBarItem { Text = label };
            item.Loaded += (_, _) =>
            {
                if (here.TryGetTarget(out var bar)) bar.Paint(v);
            };
            _items.Add((v, item));
            _bar.Items.Add(item);
        }
        Mark();
        _bar.SelectionChanged += (_, _) =>
        {
            if (here.TryGetTarget(out var bar)) bar.Pick();
        };
        Children.Add(_bar);
    }

    private void Pick()
    {
        if (_marking || _items.Find(i => i.Item == _bar.SelectedItem) is not { Item: not null } picked || Equals(picked.Value, _value)) return;
        _value = picked.Value;
        Picked?.Invoke(_value);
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

    public void SetLabel(T value, string label)
    {
        if (_items.Find(i => Equals(i.Value, value)).Item is { } item && item.Text != label) item.Text = label;
    }

    /// <summary>The same with how many there are, quieter than the label, or red for something wrong.</summary>
    public void SetLabel(T value, string label, string? count, bool alarm)
    {
        SetLabel(value, count is null ? label : $"{label} {count}");
        var now = count is null ? default : (label.Length + 1, count.Length, alarm);
        if (_counts.GetValueOrDefault(value) == now) return;
        _counts[value] = now;
        Paint(value);
    }

    // The bar has one color for all of a label, and its text exists once the item shows.
    private void Paint(T value)
    {
        if (!_counts.TryGetValue(value, out var count) || Text(_items.Find(i => Equals(i.Value, value)).Item) is not { } text) return;
        text.TextHighlighters.Clear();
        if (count.Length == 0) return;
        var part = new TextHighlighter { Foreground = (count.Alarm ? Theme.Danger : Theme.Caption).Brush, Background = Theme.T1.Fade(0).Brush };
        part.Ranges.Add(new() { StartIndex = count.Start, Length = count.Length });
        text.TextHighlighters.Add(part);
    }

    private static TextBlock? Text(DependencyObject from)
    {
        for (int i = 0; i < VisualTreeHelper.GetChildrenCount(from); i++)
            if (VisualTreeHelper.GetChild(from, i) is var child && (child as TextBlock ?? Text(child)) is { } found) return found;
        return null;
    }

    private void Mark()
    {
        _marking = true;
        _bar.SelectedItem = _items.Find(i => Equals(i.Value, _value)).Item;
        _marking = false;
    }
}
