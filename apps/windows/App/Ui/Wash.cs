using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Rivulet.App;

/// <summary>How far down a page the color reaches: most of the way, less far behind settings and tiles, or only over the bar of a dense list.</summary>
public enum WashReach { Far, Near, Bar }

/// <summary>Rivulet's color over a page's ground or the window's own material, strongest at the top and gone further down.</summary>
public sealed partial class Wash : Grid
{
    private const int Steps = 16;
    private const double BarHeight = 146;

    private readonly GradientStop[] _stops = [.. Enumerable.Range(0, Steps + 1).Select(i => new GradientStop { Offset = (double)i / Steps })];
    private readonly Border _color;
    private WashReach _reach;
    private WashChoice _choice;
    private bool _plain, _calm;

    public Wash()
    {
        IsHitTestVisible = false;
        var brush = new LinearGradientBrush { StartPoint = new(0, 0), EndPoint = new(0, 1) };
        foreach (var stop in _stops) brush.GradientStops.Add(stop);
        Children.Add(_color = new() { Background = brush, VerticalAlignment = VerticalAlignment.Top });
        SizeChanged += (_, _) => Lay();
        this.Painted(Paint);
    }

    public WashReach Reach
    {
        set
        {
            _reach = value;
            Lay();
            Paint();
        }
    }

    /// <summary>The color and the strength chosen for it.</summary>
    public WashChoice Choice
    {
        set
        {
            _choice = value;
            Lay();
            Paint();
        }
    }

    /// <summary>The system shows no transparency: past the usual strength it stays there.</summary>
    public bool Calm
    {
        set
        {
            _calm = value;
            Lay();
            Paint();
        }
    }

    private WashChoice Drawn => _calm ? _choice with { Strength = Math.Min(_choice.Strength, WashChoice.Usual) } : _choice;

    /// <summary>High contrast has the system's colors alone.</summary>
    public bool Plain
    {
        set
        {
            _plain = value;
            Paint();
        }
    }

    private void Lay() => _color.Height = Drawn.Reach * _reach switch { WashReach.Far => 0.74 * ActualHeight, WashReach.Near => 0.58 * ActualHeight, _ => Math.Min(BarHeight, ActualHeight) };

    private void Paint()
    {
        bool none = _plain || _choice.Strength <= 0;
        _color.Visibility = none ? Visibility.Collapsed : Visibility.Visible;
        if (none) return;
        var own = Theme.WashTop.Color;
        (uint rgb, double opacity) = Drawn.Turn(own.Rgb(), own.A / 255.0, Theme.PresetBlue.Color.Rgb());
        double share = _reach == WashReach.Bar ? 0.76 : 1;
        // It thins out evenly to the eye, with no edge where it ends.
        foreach (var stop in _stops) stop.Color = Tint.Of(rgb, opacity * share * Math.Pow(1 - stop.Offset, 1.35));
    }
}
