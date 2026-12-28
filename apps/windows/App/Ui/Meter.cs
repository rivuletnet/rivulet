using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Shapes;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>A reading on a rail, with a tick where it usually stands.</summary>
public sealed partial class Meter : Canvas
{
    private readonly Rectangle _rail = new() { Height = 3, RadiusX = 1.5, RadiusY = 1.5, Fill = Theme.Rail.Brush };
    private readonly Rectangle _fill = new() { Height = 3, RadiusX = 1.5, RadiusY = 1.5 };
    private readonly Rectangle _tick = new() { Width = 1, Height = 10, Fill = Theme.T1.Fade(0.68).Brush };
    private (double? Now, double? Usual, double Limit) _shown;

    /// <param name="width">As wide as its place when not given.</param>
    public Meter(double width = double.NaN)
    {
        Height = 12;
        VerticalAlignment = VerticalAlignment.Center;
        foreach (var part in new[] { _rail, _fill, _tick }) Children.Add(part);
        SetTop(_rail, 4.5);
        SetTop(_fill, 4.5);
        SetTop(_tick, 1);
        Width = width;
        SizeChanged += (_, _) => Lay();
    }

    public void Show(Measure? measure, double limit, Tint tint)
    {
        Opacity = measure is null ? 0 : 1;
        Show(measure?.Median, measure?.Reference, limit, tint);
    }

    /// <summary>The rail stays without a reading.</summary>
    public void Show(double? now, double? usual, double limit, Tint tint)
    {
        _shown = (now, usual, limit);
        _fill.Fill = tint.Brush;
        Lay();
    }

    /// <summary>What times beside each other are measured on.</summary>
    public static double Limit(IEnumerable<InsightMeasure> times) => Math.Max(1, times.Select(t => Math.Max(t.NowMs ?? 0, t.UsualMs ?? 0)).DefaultIfEmpty().Max()) * 1.12;

    private void Lay()
    {
        double width = double.IsNaN(Width) ? ActualWidth : Width;
        var (now, usual, limit) = _shown;
        if (width <= 0 || limit <= 0) return;
        _rail.Width = width;
        _fill.Width = now is { } reading ? Math.Clamp(width * reading / limit, 2.5, width) : 0;
        _tick.Visibility = usual is null ? Visibility.Collapsed : Visibility.Visible;
        if (usual is { } at) SetLeft(_tick, Math.Clamp(Math.Round(width * at / limit), 0.5, width - 0.5) - 0.5);
    }
}
