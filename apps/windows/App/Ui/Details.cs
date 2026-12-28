using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Rivulet.App;

/// <param name="Tint">The value's color, when it says something.</param>
/// <param name="Copy">A click on the value copies it.</param>
public sealed record Detail(string Name, string Value, Tint? Tint = null, bool Copy = false);

/// <param name="Extra">A control of the page's own under the rows; it stays the same one while the section shows.</param>
public sealed record DetailSection(string Title, IReadOnlyList<Detail> Rows, FrameworkElement? Extra = null);

/// <summary>What is known about one thing, in titled groups. New figures replace the old ones in place, so that a selection survives them.</summary>
public sealed partial class Details : StackPanel
{
    private readonly List<TextBlock> _values = [];
    private IReadOnlyList<DetailSection> _shown = [];

    public Details() => Spacing = 20;

    private static IEnumerable<object?> Shape(DetailSection s) => [s.Title, s.Extra, .. s.Rows.Select(r => (r.Name, r.Copy))];

    public void Show(IReadOnlyList<DetailSection> sections)
    {
        bool same = _shown.SelectMany(Shape).SequenceEqual(sections.SelectMany(Shape));
        _shown = sections;
        if (!same) Lay();
        foreach (var (block, row) in _values.Zip(sections.SelectMany(s => s.Rows)))
        {
            if (block.Text != row.Value) block.Text = row.Value;
            block.Foreground = (row.Tint ?? Theme.T1).Brush;
        }
    }

    private void Lay()
    {
        foreach (var old in Children.OfType<StackPanel>()) old.Children.Clear();
        Children.Clear();
        _values.Clear();
        foreach (var section in _shown)
        {
            var part = Build.Column(7, Build.Text(section.Title, 12, Theme.T3, Build.Medium));
            foreach (var row in section.Rows)
            {
                var value = Build.Wrapping("", 12.5);
                value.IsTextSelectionEnabled = !row.Copy;
                FrameworkElement host = row.Copy ? Build.Copyable(value) : value;
                _values.Add(value);
                if (row.Name.Length == 0) part.Children.Add(host);
                else
                {
                    var name = Build.Text(row.Name, 12.5, Theme.Caption);
                    name.VerticalAlignment = VerticalAlignment.Top;
                    part.Children.Add(Build.Columns("72,*", 10, name, host));
                }
            }
            if (section.Extra is { } extra) part.Children.Add(extra);
            Children.Add(part);
        }
    }
}
