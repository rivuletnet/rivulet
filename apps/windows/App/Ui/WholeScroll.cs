using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Rivulet.App;

/// <summary>Scrolls what is taller than its room, which then ends under a whole row and not through one.</summary>
public sealed partial class WholeScroll : Grid
{
    private readonly ScrollViewer _view;
    private StackPanel? _content;

    public WholeScroll(StackPanel? content, Thickness padding)
    {
        Children.Add(_view = new() { Padding = padding, VerticalAlignment = VerticalAlignment.Top });
        SizeChanged += (_, _) => Lay();
        Content = content;
    }

    public StackPanel? Content
    {
        set
        {
            if (_content is not null) _content.SizeChanged -= Lay;
            _view.Content = _content = value;
            if (_content is not null) _content.SizeChanged += Lay;
        }
    }

    private void Lay(object sender, SizeChangedEventArgs e) => Lay();

    private void Lay()
    {
        if (_content is null) return;
        double around = _view.Padding.Top + _view.Padding.Bottom, room = ActualHeight - around;
        double whole = _content.ActualHeight <= room ? 0 : Ends(_content).Where(end => end <= room).DefaultIfEmpty(0).Max();
        _view.MaxHeight = whole > 0 ? around + whole : double.PositiveInfinity;
    }

    /// <summary>Where the rows end. A title is none: it belongs to what comes under it.</summary>
    private IEnumerable<double> Ends(StackPanel panel)
    {
        foreach (var part in panel.Children.OfType<FrameworkElement>())
        {
            if (part.Visibility == Visibility.Collapsed) continue;
            if (part is StackPanel { Orientation: Orientation.Vertical } inner)
                foreach (double end in Ends(inner)) yield return end;
            else if (part is not TextBlock) yield return part.TransformToVisual(_content).TransformPoint(new(0, part.ActualHeight)).Y;
        }
    }
}
