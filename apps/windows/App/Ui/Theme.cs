using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Rivulet.App;

/// <summary>Which theme shows. The colors are generated.</summary>
public static partial class Theme
{
    // The generated colors are static too, in an order nothing promises.
    private static List<Tint>? _followed;

    public static bool IsDark { get; private set; }

    /// <summary>The theme changed, for what paints by itself.</summary>
    public static event Action? Changed;

    /// <summary>A label that is not the first thing to read; a second fade would lose it.</summary>
    public static readonly Tint Caption = T1.Fade(0.63, 0.67);
    public static readonly Tint Faint = T1.Fade(0.4, 0.42);
    public static readonly Tint Rail = T1.Fade(0.115);
    public static readonly Tint Hover = T1.Fade(0.045, 0.055);
    /// <summary>A reading worse than usual: the warning color, dark enough to read as text.</summary>
    public static readonly Tint Warning = Reject.Mix(T1, 0.34, 0.2);

    internal static void Follow(Tint tint) => (_followed ??= []).Add(tint);

    /// <summary>Follows the root's theme from here on.</summary>
    public static void Start(FrameworkElement root)
    {
        root.ActualThemeChanged += (_, _) => Update(root);
        Update(root);
    }

    private static void Update(FrameworkElement root)
    {
        bool dark = root.ActualTheme == ElementTheme.Dark;
        if (dark == IsDark) return;
        IsDark = dark;
        foreach (var tint in _followed ?? []) tint.Repaint();
        Changed?.Invoke();
    }

    /// <summary>Calls back on theme changes while the element is in the tree, and once when it enters.</summary>
    public static void Painted(this FrameworkElement element, Action paint)
    {
        element.Loaded += (_, _) =>
        {
            Changed -= paint;
            Changed += paint;
            paint();
        };
        element.Unloaded += (_, _) => Changed -= paint;
    }
}
