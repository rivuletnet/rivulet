using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Markup;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Path = Microsoft.UI.Xaml.Shapes.Path;

namespace Rivulet.App;

/// <summary>Draws icons.</summary>
public static class Symbols
{
    // Segoe MDL2 Assets on Windows 10 uses a different code point for its Blocked2 icon.
    public static readonly string Blocked = OperatingSystem.IsWindowsVersionAtLeast(10, 0, 22000) ? "\uE733" : "\uECE4";

    public static Geometry Geometry(string data) => (Geometry)XamlBindingHelper.ConvertValue(typeof(Geometry), data);

    public static FrameworkElement View(this Symbol symbol, double size, Tint tint)
    {
        if (symbol.Font is { } font)
            return new FontIcon { Glyph = font, FontSize = size, Foreground = tint.Brush, IsHitTestVisible = false, IsTextScaleFactorEnabled = false };
        return new Viewbox
        {
            Width = size, Height = size, IsHitTestVisible = false,
            Child = new Canvas
            {
                Width = 24, Height = 24,
                Children =
                {
                    new Path
                    {
                        Data = Geometry(symbol.Outline!), Stroke = tint.Brush, StrokeThickness = symbol.Stroke, StrokeStartLineCap = PenLineCap.Round,
                        StrokeEndLineCap = PenLineCap.Round, StrokeLineJoin = PenLineJoin.Round,
                    },
                },
            },
        };
    }

    /// <summary>The icon for a control that has a place of its own for one.</summary>
    public static IconElement Icon(this Symbol symbol)
    {
        if (symbol.Font is { } font) return new FontIcon { Glyph = font };
        // Such a control takes no strokes, only a picture.
        var icon = new ImageIcon { Width = 24, Height = 24 };
        icon.Painted(async () =>
        {
            var c = Theme.T1.Color;
            string picture = FormattableString.Invariant($"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="{symbol.Outline}" fill="none" stroke="#{c.R:x2}{c.G:x2}{c.B:x2}" stroke-width="{symbol.Stroke}" stroke-linecap="round" stroke-linejoin="round"/></svg>""");
            var source = new SvgImageSource { RasterizePixelWidth = 64, RasterizePixelHeight = 64 };
            using var stream = new Windows.Storage.Streams.InMemoryRandomAccessStream();
            await stream.WriteAsync(System.Runtime.InteropServices.WindowsRuntime.WindowsRuntimeBufferExtensions.AsBuffer(System.Text.Encoding.UTF8.GetBytes(picture)));
            stream.Seek(0);
            await source.SetSourceAsync(stream);
            icon.Source = source;
        });
        return icon;
    }

    /// <summary>Repaints an icon made by <see cref="View"/>.</summary>
    public static void Paint(FrameworkElement view, Tint tint)
    {
        if (view is FontIcon icon) icon.Foreground = tint.Brush;
        else if (view is Viewbox { Child: Canvas { Children: [Path path] } }) path.Stroke = tint.Brush;
    }
}
