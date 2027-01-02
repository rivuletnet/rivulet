using Microsoft.UI.Composition.SystemBackdrops;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using Windows.UI.Text;
using Windows.UI.ViewManagement;

namespace Rivulet.App;

/// <summary>The few shapes every page is put together from.</summary>
public static class Build
{
    public static readonly FontWeight Medium = FontWeights.Medium, Semibold = FontWeights.SemiBold;

    /// <summary>How much larger than usual Windows shows text, for the widths that have to hold it.</summary>
    public static readonly double TextScale = new UISettings().TextScaleFactor;

    /// <summary>What a list leaves free at the end of its rows, long or not: under the pointer the scroll bar opens over them.</summary>
    public const double Bar = 18;

    public static TextBlock Text(string text = "", double size = 13, Tint? tint = null, FontWeight? weight = null)
    {
        var block = new TextBlock
        {
            Text = text, FontSize = size, Foreground = (tint ?? Theme.T1).Brush, TextTrimming = TextTrimming.CharacterEllipsis,
            TextWrapping = TextWrapping.NoWrap, VerticalAlignment = VerticalAlignment.Center,
        };
        if (weight is { } w) block.FontWeight = w;
        // Figures that change in place do not move what follows them.
        Typography.SetNumeralAlignment(block, FontNumeralAlignment.Tabular);
        return block;
    }

    /// <summary>Tells the whole of a text while it is cut short, and nothing while it is not.</summary>
    public static TextBlock Whole(this TextBlock block)
    {
        void Tell() => ToolTipService.SetToolTip(block, block.IsTextTrimmed ? block.Text : null);
        block.IsTextTrimmedChanged += (_, _) => Tell();
        block.RegisterPropertyChangedCallback(TextBlock.TextProperty, (_, _) => Tell());
        return block;
    }

    /// <summary>What an author wrote, its commands in the letters of code.</summary>
    public static void Written(TextBlock block, string text)
    {
        var pieces = RuleLayout.Pieces(text);
        string all = RuleLayout.Read(text);
        if (block.Text != all) block.Text = all;
        else if (block.Tag as string == text) return;
        block.Tag = text;
        if (!pieces.Any(p => p.Code)) return;
        block.Inlines.Clear();
        foreach (var (piece, code) in pieces)
        {
            var run = new Run { Text = piece };
            if (code) run.FontFamily = (FontFamily)Application.Current.Resources["CodeFont"];
            block.Inlines.Add(run);
        }
    }

    public static TextBlock Wrapping(string text, double size = 13, Tint? tint = null)
    {
        var block = Text(text, size, tint);
        block.TextWrapping = TextWrapping.Wrap;
        block.TextTrimming = TextTrimming.None;
        return block;
    }

    /// <summary>A figure with its unit smaller after it, on one baseline.</summary>
    public static void Figure(TextBlock block, string text, double unitSize, Tint? unitTint = null, string gap = " ")
    {
        int split = text.IndexOf(' ');
        block.Inlines.Clear();
        if (split < 0)
        {
            block.Text = text;
            return;
        }
        block.Inlines.Add(new Run { Text = text[..split] });
        block.Inlines.Add(new Run { Text = gap + text[(split + 1)..], FontSize = unitSize, FontWeight = FontWeights.Normal, Foreground = (unitTint ?? Theme.Caption).Brush });
    }

    public static StackPanel Row(double spacing, params UIElement[] children) => Stack(Orientation.Horizontal, spacing, children);
    public static StackPanel Column(double spacing, params UIElement[] children) => Stack(Orientation.Vertical, spacing, children);

    private static StackPanel Stack(Orientation orientation, double spacing, UIElement[] children)
    {
        var panel = new StackPanel { Orientation = orientation, Spacing = spacing };
        foreach (var child in children) panel.Children.Add(child);
        return panel;
    }

    /// <summary>Children side by side in the given columns: `*`, `auto` or a width.</summary>
    public static Grid Columns(string widths, double spacing, params FrameworkElement[] children)
    {
        var grid = new Grid { ColumnSpacing = spacing };
        foreach (string w in widths.Split(',')) grid.ColumnDefinitions.Add(new() { Width = Length(w) });
        for (int i = 0; i < children.Length; i++) grid.Children.Add(children[i].At(column: i));
        return grid;
    }

    public static Grid Rows(string heights, double spacing, params FrameworkElement[] children)
    {
        var grid = new Grid { RowSpacing = spacing };
        foreach (string h in heights.Split(',')) grid.RowDefinitions.Add(new() { Height = Length(h) });
        for (int i = 0; i < children.Length; i++) grid.Children.Add(children[i].At(row: i));
        return grid;
    }

    /// <summary>A line between groups of buttons in a bar.</summary>
    public static Border Divider() => new() { Width = 1, Height = 16, Background = Theme.Rail.Brush, VerticalAlignment = VerticalAlignment.Center, Margin = new(4, 0, 4, 0) };

    /// <summary>What a page lists, under the bar that says which of it.</summary>
    public static Border Sheet(FrameworkElement content) => new() { BorderBrush = Theme.Line.Brush, BorderThickness = new(0, 1, 0, 0), Child = content };

    private static GridLength Length(string s) => s.Trim() switch
    {
        "auto" => GridLength.Auto,
        ['.' or (>= '0' and <= '9'), .., '*'] and var stars => new(double.Parse(stars[..^1], System.Globalization.CultureInfo.InvariantCulture), GridUnitType.Star),
        "*" => new(1, GridUnitType.Star),
        var px => new(double.Parse(px, System.Globalization.CultureInfo.InvariantCulture)),
    };

    public static T At<T>(this T element, int row = 0, int column = 0) where T : FrameworkElement
    {
        Grid.SetRow(element, row);
        Grid.SetColumn(element, column);
        return element;
    }

    public static T Margin<T>(this T element, double left, double top, double right, double bottom) where T : FrameworkElement
    {
        element.Margin = new(left, top, right, bottom);
        return element;
    }

    public static T Align<T>(this T element, HorizontalAlignment h, VerticalAlignment v = VerticalAlignment.Center) where T : FrameworkElement
    {
        element.HorizontalAlignment = h;
        element.VerticalAlignment = v;
        return element;
    }

    public static T Sized<T>(this T element, double width = double.NaN, double height = double.NaN) where T : FrameworkElement
    {
        element.Width = width;
        element.Height = height;
        return element;
    }

    /// <summary>What the pointer and a screen reader are told about an element that has no words of its own.</summary>
    public static T Tip<T>(this T element, string? text) where T : FrameworkElement
    {
        if (ToolTipService.GetToolTip(element) as string != text) ToolTipService.SetToolTip(element, text);
        AutomationProperties.SetName(element, text ?? "");
        return element;
    }

    /// <summary>An icon that says in its tip what it stands for: one alone lets the pointer through.</summary>
    public static Border Mark(Symbol symbol, double size, Tint tint) => new() { Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent), Child = symbol.View(size, tint), VerticalAlignment = VerticalAlignment.Center };

    public static T Named<T>(this T element, string name) where T : FrameworkElement
    {
        AutomationProperties.SetName(element, name);
        return element;
    }

    public static Style Style(string key) => (Style)Application.Current.Resources[key];

    /// <summary>A button that is only its content until the pointer is over it.</summary>
    public static Button Quiet(UIElement content, Action? click = null, double inset = 6)
    {
        var button = new WordedButton { Content = content, Style = Style("QuietButton"), Padding = new(inset, 0, inset, 0), Margin = new(-inset, 0, -inset, 0) };
        if (click is not null) button.Click += (_, _) => click();
        return button;
    }

    /// <summary>What a button shows while what it does goes on.</summary>
    public static ProgressRing Spinner(double size) => new() { Width = size, Height = size, MinWidth = 0, MinHeight = 0, IsActive = true };

    /// <summary>An icon on its own, as in the title bar; its words are the tip.</summary>
    public static Button IconButton(Symbol symbol, string tip, Action? click = null, double size = 15, double side = 32)
    {
        var button = new Button
        {
            Content = symbol.View(size, Theme.T2), Style = Style("QuietButton"), Width = side, Height = side, Padding = new(0),
            HorizontalContentAlignment = HorizontalAlignment.Center,
        };
        if (click is not null) button.Click += (_, _) => click();
        return button.Tip(tip);
    }

    public static Button Link(string text, Action click)
    {
        var button = new Button { Content = Text(text, 13, Theme.AccentText), Style = Style("QuietButton"), Padding = new(6, 3, 6, 3), Margin = new(-6, 0, 0, 0) };
        button.Click += (_, _) => click();
        return button;
    }

    /// <summary>A panel that opens from an element, as wide as asked and as tall as it needs up to a limit.</summary>
    public static Flyout Flyout(double width, UIElement content, Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.Bottom) => new Flyout
    {
        Placement = placement,
        // The room around the content scrolls with it: a row that lights up reaches into it.
        Content = new ScrollViewer { Content = new Border { Padding = new(18, 16, 18, 16), Child = content }, Width = width, MaxHeight = 460 },
    }.Grounded();

    /// <summary>
    /// What a flyout lies on: the desktop's acrylic, which only one with a window of its own can
    /// have. One kept inside the app's window draws its ground itself.
    /// </summary>
    public static Flyout Grounded(this Flyout flyout, bool inside = false)
    {
        flyout.ShouldConstrainToRootBounds = inside;
        bool acrylic = !inside && DesktopAcrylicController.IsSupported();
        flyout.SystemBackdrop = acrylic ? new DesktopAcrylicBackdrop() : null;
        flyout.FlyoutPresenterStyle = Style(acrylic ? "PlainFlyout" : "InnerFlyout");
        return flyout;
    }

    /// <summary>On its way to a value it already has; at once where Windows is told not to animate.</summary>
    public static void Glide(DependencyObject what, string property, double from, double to, TimeSpan over)
    {
        if (from == to || !new UISettings().AnimationsEnabled) return;
        var move = new DoubleAnimation { From = from, To = to, Duration = over, EnableDependentAnimation = true, EasingFunction = new CubicEase { EasingMode = EasingMode.EaseOut } };
        Storyboard.SetTarget(move, what);
        Storyboard.SetTargetProperty(move, property);
        new Storyboard { FillBehavior = FillBehavior.Stop, Children = { move } }.Begin();
    }

    /// <summary>The part of a control's template that goes by a name, once it is laid out.</summary>
    public static FrameworkElement? PartOf(DependencyObject root, string name)
    {
        for (int i = 0; i < VisualTreeHelper.GetChildrenCount(root); i++)
            if (VisualTreeHelper.GetChild(root, i) is FrameworkElement child && (child.Name == name ? child : PartOf(child, name)) is { } found) return found;
        return null;
    }

    /// <summary>What scrolls a control's contents, once it is laid out.</summary>
    public static ScrollViewer? Scroller(DependencyObject root)
    {
        for (int i = 0; i < VisualTreeHelper.GetChildrenCount(root); i++)
            if (VisualTreeHelper.GetChild(root, i) is var child && (child as ScrollViewer ?? Scroller(child)) is { } found) return found;
        return null;
    }

    /// <summary>All that scrolls in a page, as it stands from the top.</summary>
    public static IEnumerable<ScrollViewer> Scrollers(DependencyObject root)
    {
        if (root is UIElement { Visibility: Visibility.Collapsed } or TextBox) yield break;
        if (root is ScrollViewer own) yield return own;
        for (int i = 0; i < VisualTreeHelper.GetChildrenCount(root); i++)
            foreach (var found in Scrollers(VisualTreeHelper.GetChild(root, i))) yield return found;
    }

    /// <summary>Puts the scroll bar into a dialog's margin: what scrolls ends where the buttons under it do.</summary>
    public static ScrollViewer Gutter(ScrollViewer scroller)
    {
        (scroller.Margin, scroller.Padding) = (new(0, 0, -16, 0), new(0, 0, 16, 0));
        return scroller;
    }

    /// <summary>A name on the left and its value on the right.</summary>
    public static Grid Fact(string name, string value, double spacing = 12)
    {
        var label = Text(name, 13, Theme.Caption);
        var figure = Wrapping(value);
        figure.HorizontalAlignment = HorizontalAlignment.Right;
        figure.TextAlignment = TextAlignment.Right;
        figure.IsTextSelectionEnabled = true;
        return Columns("auto,*", spacing, label, figure);
    }

    /// <summary>A surface of its own on the page.</summary>
    public static Border Card(UIElement content, string style = "Card") => new() { Style = Style(style), Child = content };

    /// <summary>Says that what stands here is being read. It is seen only once that takes a while: an answer mostly comes at once, and a sign that flashes says nothing.</summary>
    public static ProgressRing Reading(double size)
    {
        var ring = new ProgressRing { Width = size, Height = size, MinWidth = 0, MinHeight = 0, Opacity = 0 };
        var late = new Ticker(TimeSpan.FromMilliseconds(300), () => ring.Opacity = 1, once: true);
        void Turn()
        {
            late.Stop();
            ring.Opacity = 0;
            if (ring.IsActive && ring.IsLoaded) late.Start();
        }
        ring.Loaded += (_, _) => Turn();
        ring.Unloaded += (_, _) => late.Stop();
        ring.RegisterPropertyChangedCallback(ProgressRing.IsActiveProperty, (_, _) => Turn());
        return ring;
    }

    public static Border Rule() => new() { Height = 1, Background = Theme.Line.Brush };

    public static MenuFlyoutItem Item(string text, Action click, Symbol? symbol = null, bool enabled = true)
    {
        var item = new MenuFlyoutItem { Text = text, IsEnabled = enabled };
        if (symbol is not null) item.Icon = symbol.Icon();
        // A picture does not go gray by itself.
        if (!enabled && symbol is { Font: null }) item.Icon.Opacity = 0.36;
        item.Click += (_, _) => click();
        return item;
    }

    /// <summary>A quiet button that opens a menu, made anew each time.</summary>
    public static Button MenuButton(FrameworkElement label, Func<MenuFlyout> menu, double height = 32)
    {
        var button = Quiet(Columns("auto,auto", 5, label, Symbol.Expand.View(8, Theme.T2)), null, 9);
        button.Margin = new(0);
        button.Height = height;
        button.Click += (_, _) =>
        {
            var flyout = menu();
            flyout.Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.BottomEdgeAlignedLeft;
            flyout.ShowAt(button);
        };
        return button;
    }

    /// <summary>One of a few in a menu, the chosen one marked.</summary>
    public static RadioMenuFlyoutItem Radio(string text, bool on, Action pick)
    {
        var item = new RadioMenuFlyoutItem { Text = text, IsChecked = on };
        item.Click += (_, _) => pick();
        return item;
    }

    /// <summary>A context menu made anew each time: one shown again after it led to a dialog loses the first click.</summary>
    public static void Menu(this FrameworkElement on, Func<MenuFlyout> make) => on.ContextRequested += (_, e) =>
    {
        e.Handled = true;
        if (e.TryGetPosition(on, out var at)) make().ShowAt(on, new Microsoft.UI.Xaml.Controls.Primitives.FlyoutShowOptions { Position = at });
        else make().ShowAt(on);
    };

    public static ToggleMenuFlyoutItem Toggle(string text, bool on, Action<bool> set, bool enabled = true)
    {
        var item = new ToggleMenuFlyoutItem { Text = text, IsChecked = on, IsEnabled = enabled };
        item.Click += (_, _) => set(item.IsChecked);
        return item;
    }

    public static bool Down(Windows.System.VirtualKey key) =>
        Microsoft.UI.Input.InputKeyboardSource.GetKeyStateForCurrentThread(key).HasFlag(Windows.UI.Core.CoreVirtualKeyStates.Down);

    public static KeyboardAccelerator Key(Windows.System.VirtualKey key, Windows.System.VirtualKeyModifiers modifiers, Action run)
    {
        var accelerator = new KeyboardAccelerator { Key = key, Modifiers = modifiers };
        accelerator.Invoked += (_, e) =>
        {
            e.Handled = true;
            if (!Composing.IsActive && (e.Element is not FrameworkElement on || EditorDialog.CanOpen(on))) run();
        };
        return accelerator;
    }

    /// <summary>Text that copies itself when clicked, and says so for a moment.</summary>
    public static Button Copyable(TextBlock text)
    {
        var icon = (FontIcon)Symbol.Copy.View(10, Theme.T4);
        var button = Quiet(Columns("*,auto", 5, text, icon), null, 4);
        button.HorizontalAlignment = HorizontalAlignment.Left;
        ToolTipService.SetToolTip(button, L.Get("Copy"));
        button.Click += async (_, _) =>
        {
            Copy(text.Text);
            icon.Glyph = Symbol.Check.Font;
            icon.Foreground = Theme.Ok.Brush;
            await Task.Delay(1200);
            icon.Glyph = Symbol.Copy.Font;
            icon.Foreground = Theme.T4.Brush;
        };
        return button;
    }

    public static void Copy(string text)
    {
        var data = new Windows.ApplicationModel.DataTransfer.DataPackage();
        data.SetText(text);
        Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(data);
    }
}

/// <summary>A button with several texts in it, which a screen reader reads as they are now unless it was given a name.</summary>
public sealed partial class WordedButton : Button
{
    protected override AutomationPeer OnCreateAutomationPeer() => new Peer(this);

    private static IEnumerable<string> Words(object? content) => content switch
    {
        TextBlock { Visibility: Visibility.Visible } text => [text.Text],
        Panel { Visibility: Visibility.Visible } panel => panel.Children.SelectMany(Words),
        Border { Visibility: Visibility.Visible } border => Words(border.Child),
        _ => [],
    };

    private sealed partial class Peer(WordedButton button) : ButtonAutomationPeer(button)
    {
        protected override string GetNameCore() => base.GetNameCore() is { Length: > 0 } given ? given : string.Join(L.Get("Comma"), Words(button.Content).Where(t => t.Length > 0));
    }
}
