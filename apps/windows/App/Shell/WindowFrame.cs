using Microsoft.UI;
using Microsoft.UI.Composition.SystemBackdrops;
using Microsoft.UI.Input;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;
using Windows.Graphics;
using Windows.System;
using Windows.UI.ViewManagement;

namespace Rivulet.App;

/// <summary>What the app's windows have in common: the material and the page's ground on it, a title bar with controls in it, the look, and where they stand.</summary>
public sealed class WindowFrame
{
    public const double BarHeight = 48;

    private readonly Window _window;
    private readonly Grid _root;
    private readonly bool _customBar = AppWindowTitleBar.IsCustomizationSupported();
    private readonly Func<IEnumerable<FrameworkElement>> _controls;
    private readonly Action<double> _beside;
    private readonly Lifetime _life;
    private readonly Wash _wash = new();
    private readonly Microsoft.UI.System.ThemeSettings _contrast;
    private readonly UISettings _system = new();
    private List<RectInt32> _regions = [];
    private bool _ended;

    /// <summary>What a page lies on, from the window's top.</summary>
    public Border Ground { get; }
    /// <summary>The page's color carried on over the column beside it, on the window's own material.</summary>
    public Wash Side { get; }
    /// <summary>The title bar.</summary>
    public Grid Bar { get; } = new();
    public Preferences.Looks Look { get; private set; }
    public WashReach Reach { set => _wash.Reach = value; }

    private AppWindow Its => _window.AppWindow;

    /// <param name="life">Until when it follows the system and the preferences.</param>
    /// <param name="side">How far down the color reaches beside the page.</param>
    /// <param name="controls">What stands in the title bar and takes clicks.</param>
    /// <param name="beside">Told how wide the window's own buttons are at the right of the bar.</param>
    public WindowFrame(Window window, Grid root, string title, Preferences preferences, Lifetime life, WashReach side, Func<IEnumerable<FrameworkElement>> controls, Action<double> beside)
    {
        (_window, _root, _controls, _beside, _life) = (window, root, controls, beside, life);
        _contrast = Microsoft.UI.System.ThemeSettings.CreateForWindowId(Its.Id);
        life.Hears<TypedEventHandler<Microsoft.UI.System.ThemeSettings, object>>((_, _) => Dress(Look), on => _contrast.Changed += on, on => _contrast.Changed -= on);
        life.Hears<TypedEventHandler<UISettings, object>>((_, _) => window.DispatcherQueue.TryEnqueue(() => Dress(Look)),
            on => _system.AdvancedEffectsEnabledChanged += on, on => _system.AdvancedEffectsEnabledChanged -= on);
        // Its parts are laid out once more while the window goes.
        life.Ends(() => _ended = true);
        Side = new() { Reach = side };
        void Color() => _wash.Choice = Side.Choice = preferences.Wash;
        life.Hears(Color, on => preferences.Washed += on, on => preferences.Washed -= on);
        Color();
        Ground = new() { Style = Build.Style("Ground"), Child = _wash };
        Bar.Background = Theme.T1.Fade(0).Brush;
        if (MicaController.IsSupported()) window.SystemBackdrop = new MicaBackdrop();
        else root.Style = Build.Style("SolidWindow");
        window.Title = title;
        if (_customBar)
        {
            window.ExtendsContentIntoTitleBar = true;
            Its.TitleBar.PreferredHeightOption = TitleBarHeightOption.Tall;
            life.Hears(Caption, on => Theme.Changed += on, on => Theme.Changed -= on);
        }
        else _beside(0);
        Its.SetIcon(Path.Combine(System.AppContext.BaseDirectory, "Assets", "Rivulet.ico"));
    }

    /// <summary>Puts the content in, once it is all there.</summary>
    public void Fill(Preferences.Looks look)
    {
        _window.Content = _root;
        if (_customBar) _window.SetTitleBar(Bar);
        Dress(look);
        Theme.Start(_root);
        if (!_customBar) return;
        _root.SizeChanged += (_, _) => Regions();
        Bar.LayoutUpdated += (_, _) => Regions();
    }

    /// <summary>The scale of the monitor the window is on.</summary>
    private double Scale => _root.XamlRoot?.RasterizationScale ?? Native.Scale(Its);

    /// <param name="kept">Where it was: x, y, width and height.</param>
    /// <param name="least">The smallest it gets.</param>
    /// <param name="over">Without a place of its own it comes to the middle of the screen this window is on, or of the first one.</param>
    public void Place(int[]? kept, bool maximized, (double Width, double Height) size, (double Width, double Height) least, AppWindow? over = null)
    {
        double scale = Native.Scale(over ?? Its);
        var area = DisplayArea.GetFromWindowId((over ?? Its).Id, DisplayAreaFallback.Nearest).WorkArea;
        if (kept is [var x, var y, var w, var h] && DisplayArea.GetFromRect(new(x, y, w, h), DisplayAreaFallback.None) is not null) Its.MoveAndResize(new(x, y, w, h));
        else
        {
            int width = Math.Min((int)Math.Round(size.Width * scale), area.Width), height = Math.Min((int)Math.Round(size.Height * scale), area.Height);
            Its.MoveAndResize(new(area.X + (area.Width - width) / 2, area.Y + (area.Height - height) / 2, width, height));
        }
        var presenter = (OverlappedPresenter)Its.Presenter;
        void Limit()
        {
            presenter.PreferredMinimumWidth = (int)(least.Width * Scale);
            presenter.PreferredMinimumHeight = (int)(least.Height * Scale);
        }
        Limit();
        _root.Loaded += (_, _) =>
        {
            Limit();
            var shown = _root.XamlRoot;
            _life.Hears<TypedEventHandler<XamlRoot, XamlRootChangedEventArgs>>((_, _) => Limit(), on => shown.Changed += on, on => shown.Changed -= on);
        };
        if (maximized) presenter.Maximize();
    }

    /// <summary>Where it stands now, for <see cref="Place"/>: as it was before when it is maximized or minimized.</summary>
    public (int[]? Window, bool Maximized) Kept(int[]? before) => Its.Presenter is not OverlappedPresenter p ? (before, false)
        : (p.State == OverlappedPresenterState.Restored ? [Its.Position.X, Its.Position.Y, Its.Size.Width, Its.Size.Height] : before, p.State == OverlappedPresenterState.Maximized);

    /// <summary>There is a window: one in the task bar is.</summary>
    public bool IsOpen => Its.IsVisible;
    /// <summary>Whether anything of it can be seen, as far as it knows.</summary>
    public bool InSight => Its.IsVisible && Its.Presenter is not OverlappedPresenter { State: OverlappedPresenterState.Minimized };
    public bool IsInFront => Native.IsInFront(Its);

    public void Show()
    {
        if (!IsOpen) Native.Darken(Its);
        Its.Show();
        if (Its.Presenter is OverlappedPresenter { State: OverlappedPresenterState.Minimized } p) p.Restore();
        _window.Activate();
        Native.Raise(Its);
    }

    /// <summary>
    /// The window goes for good, once its content is out of it: only then do the parts of that hear
    /// that they are gone.
    /// </summary>
    public void Close()
    {
        Lifetime.End(_root);
        _window.SystemBackdrop = null;
        if (_customBar) _window.SetTitleBar(null);
        _window.Content = null;
        _window.DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, _window.Close);
    }

    /// <summary>Takes it out of sight, to come back as it was.</summary>
    public void Hide() => Its.Hide();

    public void Dress(Preferences.Looks look)
    {
        if (_ended) return;
        Look = look;
        _wash.Plain = Side.Plain = _contrast.HighContrast;
        // The color runs on from the page over the column beside it; without it a line has to tell them apart.
        Ground.BorderThickness = new(_contrast.HighContrast ? 1 : 0, 0, 0, 0);
        _wash.Calm = Side.Calm = !_system.AdvancedEffectsEnabled;
        // A contrast theme is light or dark by itself, whatever is chosen here.
        if (_contrast.HighContrast) look = Tint.IsDark(_system.UIElementColor(UIElementType.Window)) ? Preferences.Looks.Dark : Preferences.Looks.Light;
        _root.RequestedTheme = look switch { Preferences.Looks.Light => ElementTheme.Light, Preferences.Looks.Dark => ElementTheme.Dark, _ => ElementTheme.Default };
        if (!_customBar) return;
        Its.TitleBar.PreferredTheme = look switch
        {
            Preferences.Looks.Light => TitleBarTheme.Light, Preferences.Looks.Dark => TitleBarTheme.Dark, _ => TitleBarTheme.UseDefaultAppMode,
        };
        Its.TitleBar.ButtonBackgroundColor = Its.TitleBar.ButtonInactiveBackgroundColor = Colors.Transparent;
        Caption();
    }

    /// <summary>The window's buttons light up like the others in the bar, letting the page's color through.</summary>
    private void Caption()
    {
        bool own = !_contrast.HighContrast;
        Its.TitleBar.ButtonHoverBackgroundColor = own ? Theme.Hover.Color : null;
        Its.TitleBar.ButtonPressedBackgroundColor = own ? Theme.Rail.Color : null;
    }

    /// <summary>The title bar drags the window except where a control stands on it.</summary>
    public void Regions()
    {
        if (_ended || !_customBar || _root.XamlRoot is null) return;
        double scale = Scale;
        _beside(Its.TitleBar.RightInset / scale);
        var rects = new List<RectInt32>();
        foreach (var control in _controls())
        {
            if (control.ActualWidth <= 0 || control.Visibility == Visibility.Collapsed) continue;
            var r = control.TransformToVisual(null).TransformBounds(new(0, 0, control.ActualWidth, control.ActualHeight));
            rects.Add(new((int)(r.X * scale), (int)(r.Y * scale), (int)Math.Ceiling(r.Width * scale), (int)Math.Ceiling(r.Height * scale)));
        }
        if (_regions.SequenceEqual(rects)) return;
        _regions = rects;
        InputNonClientPointerSource.GetForWindowId(Its.Id).SetRegionRects(NonClientRegionKind.Passthrough, [.. rects]);
    }

    /// <summary>The window's own shortcuts with Ctrl, looked at before the box with the focus: a text box has its own idea of some.</summary>
    /// <param name="allows">Whether a key may do its work now.</param>
    public void Keys(IReadOnlyDictionary<VirtualKey, Action> keys, Func<VirtualKey, bool>? allows = null) => _root.PreviewKeyDown += (_, e) =>
    {
        if (Composing.IsActive || !EditorDialog.CanOpen(_root) || !Build.Down(VirtualKey.Control) || Build.Down(VirtualKey.Shift) || Build.Down(VirtualKey.Menu)
            || !keys.TryGetValue(e.Key, out var run) || allows?.Invoke(e.Key) == false) return;
        e.Handled = true;
        run();
    };
}

/// <summary>At the foot of a window: for a moment what was just done, or what went wrong until that is closed.</summary>
public sealed partial class Foot : Grid
{
    private readonly KernelStore _store;
    private readonly InfoBar _wrong = Bar(InfoBarSeverity.Error), _said = Bar(InfoBarSeverity.Success);
    private readonly Ticker _saying;
    /// <summary>What is on its way out.</summary>
    private readonly HashSet<InfoBar> _leaving = [];
    /// <summary>The configuration that what is said calls in use.</summary>
    private SaidInUse? _about;

    private static InfoBar Bar(InfoBarSeverity severity) =>
        new() { IsClosable = true, Severity = severity, VerticalAlignment = VerticalAlignment.Bottom, HorizontalAlignment = HorizontalAlignment.Center, MaxWidth = 640, Margin = new(20) };

    /// <param name="closed">What went wrong was closed.</param>
    public Foot(KernelStore store, Action closed)
    {
        _store = store;
        _saying = new(TimeSpan.FromSeconds(8), Unsay, once: true);
        _said.Closing += (_, e) =>
        {
            if (e.Reason != InfoBarCloseReason.CloseButton) return;
            e.Cancel = true;
            Unsay();
        };
        _wrong.Closing += (_, e) =>
        {
            if (e.Reason != InfoBarCloseReason.CloseButton) return;
            e.Cancel = true;
            closed();
        };
        Children.Add(_said);
        Children.Add(_wrong);
    }

    /// <summary>Stands in the middle of what is left beside a panel on the right.</summary>
    public void Stand(double aside)
    {
        double by = aside - Padding.Right;
        if (by == 0) return;
        Padding = new(0, 0, aside, 0);
        foreach (var bar in new[] { _said, _wrong }) Motion.Across(bar, 0, bar.IsOpen ? 0.24 : 0, null, by / 2);
    }

    public void Say(string text, string? action, Action? act, string? about = null)
    {
        _about = about is null ? null : new(about, _store.Config?.File.Profile);
        var button = act is null ? null : new Button { Content = action };
        if (button is not null) button.Click += (_, _) =>
        {
            button.IsEnabled = false;
            act!();
            // What comes of it is said in the same place, and it goes only when nothing is.
            if (_said.ActionButton == button) _saying.Start(TimeSpan.FromSeconds(0.8));
        };
        (_said.Message, _said.ActionButton) = (text, button);
        Come(_said);
        _saying.Start();
    }

    private void Unsay()
    {
        _about = null;
        _saying.Stop();
        Go(_said);
    }

    /// <summary>How far down a bar is out of the window.</summary>
    private static double Under(InfoBar bar) => bar.ActualHeight + bar.Margin.Bottom;

    /// <summary>Slides it in over the window's edge. One that is there stays, and its sign says that this is another.</summary>
    private void Come(InfoBar bar)
    {
        bool there = bar.IsOpen;
        if (there && !_leaving.Remove(bar))
        {
            if (bar == _said && Build.PartOf(bar, "StandardIconArea") is { } sign) Motion.Pop(sign);
            return;
        }
        bar.IsOpen = true;
        if (!there) UpdateLayout();
        Motion.Down(bar, 0, 0.24, there ? null : Under(bar));
    }

    private void Go(InfoBar bar)
    {
        if (!bar.IsOpen || !_leaving.Add(bar)) return;
        Motion.Down(bar, Under(bar), 0.2, null, () =>
        {
            _leaving.Remove(bar);
            bar.IsOpen = false;
        });
    }

    /// <summary>Shows what is wrong, if anything. Both stand in one place, and that matters more.</summary>
    public void Update(string? wrong)
    {
        // It leaves with what it said.
        if (wrong is null) Go(_wrong);
        else
        {
            _wrong.Message = wrong;
            Come(_wrong);
        }
        if (wrong is not null || _about?.Over(_store.Config?.File.Profile) == true) Unsay();
    }
}
