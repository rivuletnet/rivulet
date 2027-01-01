using System.Numerics;
using Microsoft.UI.Composition;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Input;
using Windows.System;
using Rivulet.Control;
using Windows.UI.ViewManagement;

namespace Rivulet.App;

/// <summary>
/// Download and upload over time as bars on either side of a line. The bars are composition
/// shapes: a new second moves them without laying the page out again.
/// </summary>
public sealed partial class TrafficChartView : UserControl
{
    private const double AxisHeight = 19;

    /// <summary>A bar's shape with what it draws.</summary>
    private sealed class Piece(CompositionSpriteShape shape, CompositionRoundedRectangleGeometry outline)
    {
        private Vector2 _size, _offset, _radius;
        private CompositionColorBrush? _brush;

        // A change of focus moves no bars. Even on a new second most brushes and corner radii stay put.
        public void Place(Vector2 size, Vector2 offset, CompositionColorBrush brush)
        {
            if (_size != size) outline.Size = _size = size;
            if (size == Vector2.Zero) return;
            if (_offset != offset) outline.Offset = _offset = offset;
            var radius = new Vector2(Math.Min(1.6f, size.Y / 3));
            if (_radius != radius) outline.CornerRadius = _radius = radius;
            if (_brush != brush) shape.FillBrush = _brush = brush;
        }
    }

    private readonly HomeModel _model;
    private readonly Canvas _canvas = new() { Background = Theme.T1.Fade(0).Brush };
    private readonly Grid _plot = new() { IsHitTestVisible = false };
    private readonly TextBlock _start = Build.Text("", 11, Theme.Caption), _end = Build.Text("", 11, Theme.Caption), _caption = Build.Text("", 11);
    private readonly Compositor _compositor;
    private readonly ShapeVisual _bars, _still;
    private readonly ContainerVisual _root;
    private readonly CompositionColorBrush _down, _up, _downStrong, _upStrong, _line, _focus;
    private readonly List<(Piece Down, Piece Up)> _pieces = [];
    private readonly CompositionSpriteShape _zero, _highlight;
    private readonly CompositionRectangleGeometry _zeroRect;
    private readonly CompositionRoundedRectangleGeometry _highlightRect;
    private RatePoint?[] _slots = [];
    private RatePoint? _left;
    private TrafficRange _range;
    private int? _hover;
    private ulong? _pinned;

    /// <summary>The bar under the pointer or picked with the keyboard changed.</summary>
    public event Action? Inspecting;

    public TrafficChartView(HomeModel model)
    {
        _model = model;
        Content = _canvas;
        IsTabStop = true;
        UseSystemFocusVisuals = true;
        CornerRadius = new(4);
        foreach (var part in new FrameworkElement[] { _plot, _start, _end, _caption }) _canvas.Children.Add(part);
        _compositor = ElementCompositionPreview.GetElementVisual(_plot).Compositor;
        _down = _compositor.CreateColorBrush();
        _up = _compositor.CreateColorBrush();
        _downStrong = _compositor.CreateColorBrush();
        _upStrong = _compositor.CreateColorBrush();
        _line = _compositor.CreateColorBrush();
        _focus = _compositor.CreateColorBrush();
        _root = _compositor.CreateContainerVisual();
        _root.Clip = _compositor.CreateInsetClip();
        _still = _compositor.CreateShapeVisual();
        _bars = _compositor.CreateShapeVisual();
        _highlightRect = _compositor.CreateRoundedRectangleGeometry();
        _highlightRect.CornerRadius = new(2.5f);
        _highlight = _compositor.CreateSpriteShape(_highlightRect);
        _highlight.FillBrush = _focus;
        _zeroRect = _compositor.CreateRectangleGeometry();
        _zero = _compositor.CreateSpriteShape(_zeroRect);
        _zero.FillBrush = _line;
        _still.Shapes.Add(_highlight);
        _still.Shapes.Add(_zero);
        _root.Children.InsertAtTop(_still);
        _root.Children.InsertAtTop(_bars);
        ElementCompositionPreview.SetElementChildVisual(_plot, _root);
        SizeChanged += (_, _) => Draw(false);
        this.Painted(() => Draw(false));
        PointerMoved += (_, e) => Hover(SlotAt(e));
        PointerExited += (_, _) => Hover(null);
        PointerPressed += (_, e) =>
        {
            Focus(FocusState.Pointer);
            Pin(SlotAt(e) is { } i && _slots[i] is { } p && p.T != _pinned ? i : null);
        };
        KeyDown += Walk;
        AutomationProperties.SetName(this, Words.Text(TextTable.Event, "traffic"));
    }

    private double ChartHeight => Math.Max(0, ActualHeight - AxisHeight);
    private double Gap => _range == TrafficRange.Day ? 3 : 2;
    private double Step => (ActualWidth + Gap) / Math.Max(1, _slots.Length);

    private int? Focused => _hover ?? (_pinned is { } t && Array.FindIndex(_slots, s => s?.T == t) is >= 0 and var i ? i : null);

    /// <summary>The interval being looked at, in place of now.</summary>
    public RatePoint? Inspected => Focused is { } i ? _slots[i] : null;

    public void Update(TrafficRange range)
    {
        var before = _range == range ? _slots : [];
        if (_range != range)
        {
            _range = range;
            _hover = null;
            _pinned = null;
        }
        // The kernel has not counted the current second yet.
        ulong now = range == TrafficRange.Minute ? Clock.Now - 1000 : Clock.Now;
        _slots = Traffic.Slots(_model.Rates(range), range, now);
        if (_hover is { } h && _slots[h] is null) _hover = null;
        if (_pinned is not null && Focused is null) _pinned = null;
        bool moved = range == TrafficRange.Minute && before.Length == _slots.Length && before.Length > 1
            && before[^1] is { } last && _slots[^2] is { } second && last.T == second.T;
        _left = moved ? before[0] : null;
        Draw(moved);
        AutomationProperties.SetHelpText(this, Described());
    }

    private string Described() => (Inspected ?? _slots.LastOrDefault(s => s is not null)) is { } p
        ? L.F("TrafficSummary", Stamp(p), Words.Download, Format.Rate(p.Down), Words.Upload, Format.Rate(p.Up)) : L.Get("NoData");

    private string Stamp(RatePoint p) => _range switch
    {
        TrafficRange.Minute => Format.Clock(p.T),
        TrafficRange.Hour => Format.HourMinute(p.T),
        _ => Format.HourMinute(p.T) + L.Get("HourSuffix"),
    };

    private void Draw(bool moved)
    {
        double width = ActualWidth, height = ChartHeight;
        if (width <= 0 || height <= 0) return;
        int? focus = Focused;
        Colors(focus is not null);
        _plot.Width = width;
        _plot.Height = height;
        var size = new Vector2((float)width, (float)height);
        _root.Size = _still.Size = size;
        // Room on the left for the bar that is leaving.
        float step = (float)Step;
        _bars.Size = size + new Vector2(step, 0);
        bool visible = _slots.Length > 0 && DrawBars(focus, height);
        _bars.StopAnimation("Offset.X");
        if (moved && visible && focus is null && new UISettings().AnimationsEnabled)
        {
            var slide = _compositor.CreateScalarKeyFrameAnimation();
            slide.InsertKeyFrame(0, 0);
            slide.InsertKeyFrame(1, -step, _compositor.CreateCubicBezierEasingFunction(new(0, 0), new(0.58f, 1)));
            slide.Duration = TimeSpan.FromMilliseconds(350);
            _bars.StartAnimation("Offset.X", slide);
        }
        else _bars.Offset = new(-step, 0, 0);
        DrawAxis(width, height);
    }

    private void Colors(bool focused)
    {
        double older = focused ? TrafficChart.DimmedOpacity : TrafficChart.OlderOpacity;
        _down.Color = Theme.DownBar.Fade(older).Color;
        _up.Color = Theme.UpBar.Fade(older).Color;
        _downStrong.Color = Theme.DownBar.Color;
        _upStrong.Color = Theme.UpBar.Color;
        _line.Color = Theme.Rail.Color;
        _focus.Color = Theme.T1.Fade(0.07).Color;
    }

    private bool DrawBars(int? focus, double height)
    {
        double scale = XamlRoot?.RasterizationScale ?? 1;
        var (bars, zero) = TrafficChart.Layout(_slots, ActualWidth + Gap, height, Gap, scale);
        while (_pieces.Count < _slots.Length + 1) _pieces.Add((Make(), Make()));
        int strong = focus ?? (bars.Count > 0 ? bars[^1].Slot : -1);
        double step = Step;
        float width = (float)Math.Max(0.5, step - Gap);
        Vector2 Size(double h) => h <= 0 ? Vector2.Zero : new(width, (float)h);
        int next = 0;
        for (int i = 0; i < _pieces.Count; i++)
        {
            // The first piece stands left of the first slot: the interval that just left.
            int slot = i - 1;
            var (down, up) = _pieces[i];
            TrafficChart.Bar bar = default;
            if (slot < 0) bar = Leaving(zero, height);
            else if (next < bars.Count && bars[next].Slot == slot) bar = bars[next++];
            float x = (float)(i * step);
            down.Place(Size(bar.Down), new(x, (float)(zero - TrafficChart.LineGap - bar.Down)), slot == strong ? _downStrong : _down);
            up.Place(Size(bar.Up), new(x, (float)(zero + TrafficChart.LineGap)), slot == strong ? _upStrong : _up);
        }
        _zeroRect.Size = new((float)ActualWidth, (float)Math.Max(0.5, 1 / scale));
        _zeroRect.Offset = new(0, (float)zero);
        _highlightRect.Size = focus is null ? Vector2.Zero : new((float)step, (float)height);
        _highlightRect.Offset = new((float)((focus ?? 0) * step - Gap / 2), 0);
        return bars.Count > 0;
    }

    private TrafficChart.Bar Leaving(double zero, double height)
    {
        if (_left is not { } p) return default;
        double down = _slots.Max(s => s?.Down ?? 0), up = _slots.Max(s => s?.Up ?? 0);
        return new(-1, 0, 0, down > 0 ? Math.Min(1, p.Down / down) * (zero - 1) : 0, up > 0 ? Math.Min(1, p.Up / up) * (height - zero - 1) : 0);
    }

    private Piece Make()
    {
        var outline = _compositor.CreateRoundedRectangleGeometry();
        var shape = _compositor.CreateSpriteShape(outline);
        _bars.Shapes.Add(shape);
        return new(shape, outline);
    }

    private void DrawAxis(double width, double height)
    {
        double y = height + 4;
        _start.Text = _range == TrafficRange.Day ? "00:00" : _range.Label() + L.Get("AgoSuffix");
        _end.Text = _range == TrafficRange.Day ? "24:00" : L.Get("Now");
        _caption.Text = Caption();
        foreach (var label in new[] { _start, _end, _caption })
        {
            label.Measure(new(width, 40));
            Canvas.SetTop(label, y);
        }
        Canvas.SetLeft(_end, width - _end.DesiredSize.Width);
        Canvas.SetLeft(_caption, Math.Round((width - _caption.DesiredSize.Width) / 2));
    }

    private string Caption()
    {
        if (Inspected is not { } p) return "";
        string text = Stamp(p);
        if (_range != TrafficRange.Hour || _model.Minute(p.T) is not { } minute) return text;
        if (minute.Partial == true) text += L.Get("Ongoing");
        return text + $"    ↓ {Format.Bytes(minute.DownloadedBytes)}   ↑ {Format.Bytes(minute.UploadedBytes)}";
    }

    private int? SlotAt(PointerRoutedEventArgs e)
    {
        var point = e.GetCurrentPoint(this).Position;
        if (_slots.Length == 0 || point.Y > ChartHeight || point.X < 0 || point.X > ActualWidth) return null;
        int i = (int)((point.X + Gap / 2) / Step);
        return i < _slots.Length && _slots[i] is not null ? i : null;
    }

    private void Hover(int? slot)
    {
        if (_pinned is not null || slot == _hover) return;
        _hover = slot;
        Draw(false);
        Inspecting?.Invoke();
    }

    private void Pin(int? slot)
    {
        _hover = null;
        _pinned = slot is { } i ? _slots[i]?.T : null;
        Draw(false);
        Inspecting?.Invoke();
    }

    private void Walk(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Escape && Focused is not null) Pin(null);
        else if (e.Key is VirtualKey.Left or VirtualKey.Right)
        {
            var known = Enumerable.Range(0, _slots.Length).Where(i => _slots[i] is not null).ToList();
            if (known.Count == 0) return;
            int step = e.Key == VirtualKey.Left ? -1 : 1;
            Pin(Focused is { } f ? known[Math.Clamp(known.IndexOf(f) + step, 0, known.Count - 1)] : step < 0 ? known[^1] : known[0]);
        }
        else return;
        e.Handled = true;
        AutomationProperties.SetHelpText(this, Described());
    }
}
