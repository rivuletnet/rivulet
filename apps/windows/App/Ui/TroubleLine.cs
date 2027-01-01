using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Rivulet.App;

/// <summary>What went wrong and what to do about it. What the system said is behind 原因.</summary>
public sealed partial class TroubleLine : StackPanel
{
    private readonly TextBlock _text = Build.Wrapping("", 13, Theme.Danger), _said = Build.Wrapping("", 12.5, Theme.Caption);
    private readonly Button _why;
    private ServiceTrouble? _shown;

    public TroubleLine(HorizontalAlignment side = HorizontalAlignment.Left)
    {
        Spacing = 4;
        var align = side == HorizontalAlignment.Center ? TextAlignment.Center : TextAlignment.Left;
        foreach (var text in new[] { _text, _said }) (text.TextAlignment, text.IsTextSelectionEnabled) = (align, true);
        _why = Build.Link(L.Get("Reason"), () => Unfold(true));
        _why.HorizontalAlignment = side;
        foreach (var part in new UIElement[] { _text, _why, _said }) Children.Add(part);
        Visibility = Visibility.Collapsed;
    }

    public void Show(ServiceTrouble? trouble)
    {
        if (trouble == _shown) return;
        _shown = trouble;
        Visibility = trouble is null ? Visibility.Collapsed : Visibility.Visible;
        (_text.Text, _said.Text) = (trouble?.Text ?? "", trouble?.Why ?? "");
        Unfold(false);
    }

    private void Unfold(bool open)
    {
        _said.Visibility = open ? Visibility.Visible : Visibility.Collapsed;
        _why.Visibility = !open && _said.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }
}
