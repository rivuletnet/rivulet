using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Rivulet.App;

/// <summary>Under the title bar, for a moment: what waits under the clock from now on. It stays while the pointer is over it.</summary>
public sealed partial class Newcomer : Grid
{
    private const double Room = 8;

    private readonly TextBlock _text = Build.Text("", 13.5, null, Build.Medium);
    private readonly Border _plate;
    private readonly Ticker _staying;

    /// <param name="open">Shows more of it.</param>
    public Newcomer(Symbol sign, string more, Action open)
    {
        var press = new Button { Content = more, Padding = new(12, 4, 12, 5), MinHeight = 0 };
        press.Click += (_, _) =>
        {
            Go();
            open();
        };
        var row = Build.Row(12, sign.View(15, Theme.T2), _text.Margin(0, 0, 8, 0), press, Build.IconButton(Symbol.Close, L.Get("Close"), Go, 11, 28));
        _plate = new() { Style = Build.Style("Floating"), Shadow = new ThemeShadow(), Translation = new(0, 0, 24), Child = row, Padding = new(16, 8, 8, 8) };
        Children.Add(_plate);
        HorizontalAlignment = HorizontalAlignment.Right;
        VerticalAlignment = VerticalAlignment.Top;
        // Clear of the window's own buttons and of the clock it goes to.
        Margin = new(0, WindowFrame.BarHeight + Room, 16, 0);
        Visibility = Visibility.Collapsed;
        AutomationProperties.SetLiveSetting(_text, AutomationLiveSetting.Polite);
        _staying = new(TimeSpan.FromSeconds(8), Go, once: true);
        PointerEntered += (_, _) => _staying.Stop();
        PointerExited += (_, _) => { if (Visibility == Visibility.Visible) _staying.Start(); };
    }

    public void Come(string text)
    {
        _text.Text = text;
        Visibility = Visibility.Visible;
        UpdateLayout();
        Motion.Fade(_plate, 1, 0.2, null, 0);
        Motion.Down(_plate, 0, 0.24, -Room * 2);
        FrameworkElementAutomationPeer.CreatePeerForElement(_text)?.RaiseAutomationEvent(AutomationEvents.LiveRegionChanged);
        _staying.Start();
    }

    public void Go()
    {
        _staying.Stop();
        if (Visibility == Visibility.Collapsed) return;
        Motion.Down(_plate, -Room * 2, 0.2);
        Motion.Fade(_plate, 0, 0.2, () => Visibility = Visibility.Collapsed);
    }
}
