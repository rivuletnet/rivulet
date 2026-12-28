using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using VirtualKey = Windows.System.VirtualKey;

namespace Rivulet.App;

/// <summary>A search field that reports what is typed once the typing pauses, and is emptied with Esc.</summary>
public sealed partial class SearchBox : Grid
{
    private readonly AutoSuggestBox _box;
    private readonly Ticker _pause;
    private TextBox? _inner;
    private string _told = "";

    public event Action<string>? Changed;
    /// <summary>Enter, after what was typed is told.</summary>
    public event Action? Entered;

    public SearchBox(string prompt, double width = 200)
    {
        Width = width * (1 + (Math.Max(1, Build.TextScale) - 1) * 0.3);
        VerticalAlignment = VerticalAlignment.Center;
        _box = new() { PlaceholderText = prompt, QueryIcon = new FontIcon { Glyph = Symbol.Search.Font } };
        _box.Named(prompt);
        _pause = new(TimeSpan.FromMilliseconds(120), () => Changed?.Invoke(_told = _box.Text), once: true);
        // Not when it is loaded: hidden then, it has no parts yet.
        _box.SizeChanged += (_, _) =>
        {
            if (_inner is not null || Inner(_box) is not { } inner) return;
            _inner = inner;
            inner.IsSpellCheckEnabled = false;
            // Half a syllable of an input method is not looked for.
            inner.Watched(() => _pause.Start());
        };
        _box.TextChanged += (_, _) =>
        {
            if (Composing.IsActive) _pause.Stop(); else _pause.Start();
        };
        _box.PreviewKeyDown += (_, e) =>
        {
            if (e.Key != VirtualKey.Escape || Composing.IsActive || _box.Text.Length == 0) return;
            e.Handled = true;
            Text = "";
        };
        _box.QuerySubmitted += (_, _) =>
        {
            _pause.Stop();
            if (_box.Text != _told) Changed?.Invoke(_told = _box.Text);
            Entered?.Invoke();
        };
        Children.Add(_box);
    }

    private static TextBox? Inner(DependencyObject from)
    {
        for (int i = 0; i < VisualTreeHelper.GetChildrenCount(from); i++)
            if (VisualTreeHelper.GetChild(from, i) is var child && (child as TextBox ?? Inner(child)) is { } found) return found;
        return null;
    }

    public string Text
    {
        get => _box.Text;
        set
        {
            if (_box.Text == value) return;
            _box.Text = value;
            _pause.Stop();
            Changed?.Invoke(_told = value);
        }
    }

    /// <summary>Shows what is looked for when that was changed elsewhere; what is being typed stays.</summary>
    public void Follow(string value)
    {
        if (value != _told) Text = value;
    }

    public void Take()
    {
        _box.Focus(FocusState.Keyboard);
        _inner?.SelectAll();
    }
}
