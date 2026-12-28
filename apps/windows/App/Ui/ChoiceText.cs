using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.Foundation;

namespace Rivulet.App;

/// <summary>A choice in one line. Where there is no room for a name it quotes, the name is cut in its middle and what follows it stays.</summary>
public sealed partial class ChoiceText : Panel
{
    public static readonly DependencyProperty TextProperty = DependencyProperty.Register(nameof(Text), typeof(string), typeof(ChoiceText), new(null, (d, _) => ((ChoiceText)d).Fill()));

    private readonly TextBlock _start = Build.Text("", 14), _end = Build.Text("", 14);

    public ChoiceText()
    {
        foreach (var part in new[] { _start, _end })
        {
            // As the box or the list has it.
            part.ClearValue(TextBlock.ForegroundProperty);
            Children.Add(part);
        }
        _start.IsTextTrimmedChanged += (_, _) => Tell();
    }

    public string? Text { get => (string?)GetValue(TextProperty); set => SetValue(TextProperty, value); }

    private void Fill()
    {
        (_start.Text, _end.Text) = Quoted.Halves(Text ?? "");
        Tell();
    }

    private void Tell() => ToolTipService.SetToolTip(this, _start.IsTextTrimmed ? Text : null);

    protected override Size MeasureOverride(Size room)
    {
        _end.Measure(room);
        _start.Measure(new(Math.Max(0, room.Width - _end.DesiredSize.Width), room.Height));
        return new(_start.DesiredSize.Width + _end.DesiredSize.Width, Math.Max(_start.DesiredSize.Height, _end.DesiredSize.Height));
    }

    protected override Size ArrangeOverride(Size room)
    {
        double start = Math.Min(_start.DesiredSize.Width, Math.Max(0, room.Width - _end.DesiredSize.Width));
        _start.Arrange(new(0, 0, start, room.Height));
        _end.Arrange(new(start, 0, _end.DesiredSize.Width, room.Height));
        return room;
    }
}
