using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;

namespace Rivulet.App;

/// <summary>Keep the typed text before WinUI can clamp it or tear down the control.</summary>
public sealed class PortField
{
    public TextBox Box { get; }
    private readonly PortEditor _editor;
    private int? _port;
    private bool _filling;

    public PortField(PortEditor editor, ToggleSwitch toggle, double width)
    {
        _editor = editor;
        Box = new TextBox
        {
            Width = width, Height = 32, VerticalAlignment = VerticalAlignment.Center,
            InputScope = new InputScope { Names = { new InputScopeName(InputScopeNameValue.Number) } },
        };
        Box.Named(L.Get("Port"));
        Box.TextChanging += (_, _) => { if (!_filling) editor.Draft = Box.Text; };
        Box.KeyDown += (_, e) => { if (e.Key == Windows.System.VirtualKey.Enter) Finish(); };
        // A pointer press can move focus before the switch toggles on release.
        bool switching = false;
        Box.LosingFocus += (_, e) => switching = e.NewFocusedElement == toggle && e.FocusState == FocusState.Pointer;
        Box.LostFocus += (_, _) => { if (!switching) Finish(); };
        // A tap on a label or empty space need not move WinUI focus.
        UIElement? root = null;
        var tapped = new TappedEventHandler((_, e) =>
        {
            if (editor.Draft == null) return;
            for (var item = e.OriginalSource as DependencyObject; item != null; item = Microsoft.UI.Xaml.Media.VisualTreeHelper.GetParent(item))
                if (item == Box || item == toggle) return;
            Finish();
        });
        Box.Loaded += (_, _) =>
        {
            root = Box.XamlRoot.Content;
            root.AddHandler(UIElement.TappedEvent, tapped, true);
        };
        Box.Unloaded += (_, _) =>
        {
            root?.RemoveHandler(UIElement.TappedEvent, tapped);
            root = null;
            _ = editor.Finish();
        };
        void Released(object sender, PointerRoutedEventArgs args)
        {
            if (!switching) return;
            switching = false;
            Box.DispatcherQueue.TryEnqueue(() => Finish());
        }
        toggle.AddHandler(UIElement.PointerReleasedEvent, new PointerEventHandler(Released), true);
        toggle.AddHandler(UIElement.PointerCaptureLostEvent, new PointerEventHandler(Released), true);
        toggle.AddHandler(UIElement.PointerCanceledEvent, new PointerEventHandler(Released), true);
    }

    public void Fill(int port)
    {
        _port = port;
        if (_editor.Draft != null) return;
        _filling = true;
        Box.Text = port.ToString();
        _filling = false;
    }

    public void Finish(bool? enabled = null, string? listen = null)
    {
        _ = _editor.Finish(enabled, listen);
        if (_port is { } port) Fill(port);
    }
}
