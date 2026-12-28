using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Rivulet.App;

/// <param name="Width">Its width, or the least one when it takes a share of what is left.</param>
/// <param name="Rank">What a narrow table drops first is ranked highest; 0 always stays.</param>
/// <param name="Share">The part of the leftover width it takes.</param>
public sealed record TableColumn<K>(K Key, string Title, double Width, int Rank = 0, double Share = 0, bool Right = false, bool Sorts = true);

/// <summary>The widths of a table's columns, which its head and every row take from here.</summary>
public sealed class TableLayout<K>(params TableColumn<K>[] columns) where K : notnull
{
    private const double Gap = 12, Side = 16;
    private double _width;
    private HashSet<K> _hidden = [];

    public IReadOnlyList<TableColumn<K>> Columns { get; } = [.. columns.Select(c => c with { Width = Math.Ceiling(c.Width * Build.TextScale) })];
    public double[] Widths { get; private set; } = new double[columns.Length];
    public int Version { get; private set; }

    /// <summary>Fits the columns into a width; false when nothing changed.</summary>
    public bool Fit(double width)
    {
        if (Math.Abs(width - _width) < 1 || width <= 0) return false;
        _width = width;
        Lay();
        return true;
    }

    /// <summary>Takes columns out whatever the width; false when just these are out already.</summary>
    public bool Hide(IEnumerable<K> columns)
    {
        var hidden = columns.ToHashSet();
        if (hidden.SetEquals(_hidden)) return false;
        _hidden = hidden;
        if (_width > 0) Lay();
        return true;
    }

    private void Lay()
    {
        double width = _width;
        var kept = Columns.Where(c => !_hidden.Contains(c.Key)).ToList();
        double Need() => kept.Sum(c => c.Width + Gap) + 2 * Side;
        while (Need() > width && kept.Max(c => c.Rank) is > 0 and var worst) kept.RemoveAll(c => c.Rank == worst);
        double left = Math.Max(0, width - Need()), shares = kept.Sum(c => c.Share);
        Widths = [.. Columns.Select(c => kept.Contains(c) ? Math.Floor(c.Width + (shares > 0 ? left * c.Share / shares : 0)) : 0)];
        Version++;
    }

    /// <summary>Lays a row's cells, one per column in order, into the current widths.</summary>
    public void Apply(Grid row)
    {
        row.Padding = new(Side, 0, Side, 0);
        for (int i = 0; i < Widths.Length; i++)
        {
            if (row.ColumnDefinitions.Count <= i) row.ColumnDefinitions.Add(new());
            row.ColumnDefinitions[i].Width = new(Widths[i] > 0 ? Widths[i] + Gap : 0);
            var cell = (FrameworkElement)row.Children[i];
            Grid.SetColumn(cell, i);
            cell.Visibility = Widths[i] > 0 ? Visibility.Visible : Visibility.Collapsed;
            cell.Margin = new(0, 0, Gap, 0);
            cell.HorizontalAlignment = Columns[i].Right ? HorizontalAlignment.Right : HorizontalAlignment.Stretch;
        }
    }
}

/// <summary>A table's titles; a click sorts by one, a second click the other way.</summary>
public sealed partial class TableHead<K> : Grid where K : notnull
{
    private readonly TableLayout<K> _layout;
    private readonly List<(TableColumn<K> Column, TextBlock Title, FontIcon Arrow)> _titles = [];
    private readonly Grid _row = new();

    public event Action<K, bool>? Sorted;
    public K Order { get; private set; }
    public bool Ascending { get; private set; }

    /// <param name="firstUp">Columns whose first click sorts upwards: words, where figures start with the largest.</param>
    public TableHead(TableLayout<K> layout, K order, Func<K, bool> firstUp)
    {
        _layout = layout;
        Order = order;
        Height = 32;
        BorderBrush = Theme.Line.Brush;
        BorderThickness = new(0, 0, 0, 1);
        foreach (var column in layout.Columns)
        {
            var title = Build.Text(column.Title, 12, Theme.Caption);
            var arrow = new FontIcon { FontSize = 8, Foreground = Theme.T1.Brush, Visibility = Visibility.Collapsed, IsTextScaleFactorEnabled = false };
            _titles.Add((column, title, arrow));
            if (!column.Sorts)
            {
                _row.Children.Add(new Grid { Children = { title } });
                continue;
            }
            var both = Build.Row(4, title, arrow);
            both.HorizontalAlignment = column.Right ? HorizontalAlignment.Right : HorizontalAlignment.Left;
            var button = Build.Quiet(both, () =>
            {
                Ascending = Equals(Order, column.Key) ? !Ascending : firstUp(column.Key);
                Order = column.Key;
                Mark();
                Sorted?.Invoke(Order, Ascending);
            }, 0);
            AutomationProperties.SetName(button, column.Title);
            _row.Children.Add(button);
        }
        Children.Add(_row);
        Mark();
    }

    public void Lay() => _layout.Apply(_row);

    private void Mark()
    {
        foreach (var (column, title, arrow) in _titles)
        {
            bool on = column.Sorts && Equals(column.Key, Order);
            title.Foreground = (on ? Theme.T1 : Theme.Caption).Brush;
            title.FontWeight = on ? Build.Medium : Microsoft.UI.Text.FontWeights.Normal;
            arrow.Visibility = on ? Visibility.Visible : Visibility.Collapsed;
            arrow.Glyph = Ascending ? "\uE70E" : "\uE70D";
        }
    }
}

/// <summary>A table: its head, and rows made only where they show.</summary>
public sealed partial class Table<T, K> : Grid where T : class where K : notnull
{
    public TableHead<K> Head { get; }
    public Rows<T> Body { get; }

    private readonly TableLayout<K> _layout;

    public Table(TableLayout<K> layout, TableHead<K> head, Func<IRow<T>> make, Func<T, string> key, ListViewSelectionMode selection, NewRows news = NewRows.Anywhere)
    {
        _layout = layout;
        (Head, Body) = (head, new(make, key, selection: selection, news: news));
        RowDefinitions.Add(new() { Height = GridLength.Auto });
        RowDefinitions.Add(new());
        Children.Add(Head);
        Children.Add(Body.At(row: 1));
        SizeChanged += (_, e) =>
        {
            if (layout.Fit(e.NewSize.Width)) Lay();
        };
    }

    /// <summary>Leaves columns out that would say nothing of what is listed.</summary>
    public void Hide(params IEnumerable<K> columns)
    {
        if (_layout.Hide(columns)) Lay();
    }

    private void Lay()
    {
        Head.Lay();
        Body.Refresh();
    }
}
