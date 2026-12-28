using Microsoft.UI.Xaml.Media;
using Windows.UI;

namespace Rivulet.App;

/// <summary>
/// A color with its light and dark value. Its brush is shared and changes color with the
/// theme, so nothing has to be redrawn for a switch but what paints with <see cref="Color"/>.
/// </summary>
public sealed class Tint
{
    // A tint made from another is made once: rows ask for the same few over and over.
    private static readonly Dictionary<(Color, Color), Tint> s_made = [];
    private SolidColorBrush? _brush;

    public Color Light { get; }
    public Color Dark { get; }

    internal Tint(uint light, uint dark) : this(Split(light), Split(dark)) { }

    private Tint(Color light, Color dark) => (Light, Dark) = (light, dark);

    private static Tint Of(Color light, Color dark) =>
        s_made.TryGetValue((light, dark), out var known) ? known : s_made[(light, dark)] = new(light, dark);

    private static Color Split(uint argb) => Color.FromArgb((byte)(argb >> 24), (byte)(argb >> 16), (byte)(argb >> 8), (byte)argb);

    public Color Color => Theme.IsDark ? Dark : Light;

    public SolidColorBrush Brush
    {
        get
        {
            if (_brush is null)
            {
                _brush = new(Color);
                Theme.Follow(this);
            }
            return _brush;
        }
    }

    internal void Repaint() => _brush!.Color = Color;

    /// <summary><c>0xrrggbb</c>, let through in part.</summary>
    public static Color Of(uint rgb, double opacity = 1) => Color.FromArgb((byte)Math.Round(opacity * 255), (byte)(rgb >> 16), (byte)(rgb >> 8), (byte)rgb);

    public static bool IsDark(Color c) => 0.299 * c.R + 0.587 * c.G + 0.114 * c.B < 128;

    /// <summary>The color let through in part; one share, or one per theme.</summary>
    public Tint Fade(double light, double? dark = null) => Of(Faded(Light, light), Faded(Dark, dark ?? light));

    private static Color Faded(Color c, double share) => Color.FromArgb((byte)Math.Round(c.A * share), c.R, c.G, c.B);

    /// <summary>Moved towards another color by a share per theme.</summary>
    public Tint Mix(Tint other, double light, double dark) => Of(Mixed(Light, other.Light, light), Mixed(Dark, other.Dark, dark));

    private static Color Mixed(Color a, Color b, double t)
    {
        byte Between(byte x, byte y) => (byte)Math.Round(x + (y - x) * t);
        return Color.FromArgb(Between(a.A, b.A), Between(a.R, b.R), Between(a.G, b.G), Between(a.B, b.B));
    }
}

public static class ColorParts
{
    /// <summary><c>0xrrggbb</c>.</summary>
    public static uint Rgb(this Color c) => (uint)(c.R << 16 | c.G << 8 | c.B);
}
