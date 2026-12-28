using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>The parts of the way to a site: what they take now above what they usually take.</summary>
public sealed partial class WayTimes : StackPanel
{
    public WayTimes(InsightSiteOutbound way, InsightLeg? slowIn)
    {
        Spacing = 7;
        var parts = way.Segments ?? [];
        double now = parts.Sum(p => p.NowMs ?? 0), usual = parts.Sum(p => p.UsualMs ?? 0), limit = Math.Max(1, Math.Max(now, usual));
        Tint Of(InsightLeg leg) => leg == slowIn ? Theme.Reject : Leg(leg);
        Children.Add(Line("现在", [.. parts.Select(p => (p.Leg, p.NowMs, Of(p.Leg)))], limit, way.Response.NowMs, true));
        if (usual > 0) Children.Add(Line("平时", [.. parts.Select(p => (p.Leg, p.UsualMs, Leg(p.Leg).Fade(0.5)))], limit, way.Response.UsualMs, false));
        var legend = new Wrap { Margin = new(0, 4, 0, 0) };
        foreach (var part in parts)
        {
            var dot = new Border { Width = 7, Height = 7, CornerRadius = new(3.5), Background = Of(part.Leg).Brush, VerticalAlignment = VerticalAlignment.Center };
            string ms = part.NowMs is { } v ? Format.Ms(v).Replace(" ms", "", StringComparison.Ordinal) : "—";
            legend.Children.Add(Build.Row(5, dot, Build.Text(ProblemWords.Leg(part.Leg), 12, Theme.Caption), Build.Text(ms, 12, Theme.T2)).Margin(0, 0, 6, 0));
        }
        Children.Add(legend);
    }

    public static Tint Leg(InsightLeg leg) => leg switch
    {
        InsightLeg.Router or InsightLeg.Broadband or InsightLeg.Dns => Theme.LegLocal, InsightLeg.Node => Theme.LegNode, InsightLeg.Site => Theme.LegSite, _ => Theme.T4,
    };

    private static Grid Line(string name, (InsightLeg Leg, double? Time, Tint Tint)[] parts, double limit, double? total, bool now)
    {
        var bar = new Grid { Height = now ? 16 : 8, ColumnSpacing = 2, VerticalAlignment = VerticalAlignment.Center };
        double left = limit;
        foreach (var (leg, time, tint) in parts)
        {
            if (time is not > 0) continue;
            left -= time.Value;
            bar.ColumnDefinitions.Add(new() { Width = new(time.Value, GridUnitType.Star), MinWidth = 3 });
            var piece = new Border { CornerRadius = new(3), Background = tint.Brush }.At(column: bar.ColumnDefinitions.Count - 1);
            bar.Children.Add(piece.Tip($"{ProblemWords.Leg(leg)} {Format.Ms(time.Value)}"));
        }
        if (left > 0) bar.ColumnDefinitions.Add(new() { Width = new(left, GridUnitType.Star) });
        var figure = Build.Text("", 13, null, now ? Build.Semibold : null).Align(HorizontalAlignment.Right);
        Build.Figure(figure, total is { } ms ? Format.Ms(ms) : "—", 11);
        return Build.Columns("28,*,62", 10, Build.Text(name, 12, Theme.Caption), bar, figure);
    }
}

/// <summary>The hosts that were not reached, where each of them got stuck and how often it was tried.</summary>
public sealed partial class TroubledHosts : StackPanel
{
    /// <param name="marked">They are caught in a listed problem.</param>
    public TroubledHosts(IReadOnlyList<HostTrouble> hosts, bool marked)
    {
        foreach (var host in hosts)
        {
            var line = Build.Columns("*,auto,auto", 10, Build.Text(host.Host, 12.5, marked ? Theme.Danger : Theme.T1).Whole(), Build.Text(host.Stage, 12.5, Theme.Caption),
                Build.Text($"{host.Attempts} 次", 12.5, Theme.Caption).Align(HorizontalAlignment.Right).Sized(36));
            line.Height = 24;
            Children.Add(line);
        }
    }
}

/// <summary>
/// Times over a period, the usual range behind them. The stretch a problem ran in stands
/// out; the rest is quiet.
/// </summary>
public sealed partial class CurveView : Grid
{
    private const double Labels = 52, Foot = 20;

    private readonly Canvas _plot = new() { Background = Theme.T1.Fade(0).Brush }, _over = new() { IsHitTestVisible = false };
    private readonly Ellipse _dot = new() { Width = 6, Height = 6, Fill = Theme.T1.Brush };
    private readonly TextBlock _reading = Build.Text("", 11.5, null, Build.Medium);
    private readonly Border _said;
    private InsightCurve? _curve;
    private IReadOnlyList<InsightCurvePoint> _points = [];
    private ulong _from, _until;
    private (ulong From, ulong Until)? _stretch;
    private bool _live;
    private double _top = 1, _half = 0.5;

    public CurveView()
    {
        _said = new() { Style = Build.Style("Floating"), CornerRadius = new(4), Padding = new(6, 1, 6, 2), Child = _reading };
        Children.Add(_plot);
        Children.Add(_over);
        SizeChanged += (_, _) => Draw();
        _plot.PointerMoved += (_, e) => Read(e.GetCurrentPoint(_plot).Position.X);
        _plot.PointerExited += (_, _) => _over.Children.Clear();
    }

    /// <param name="stretch">The problem's stretch.</param>
    /// <param name="live">It ends now.</param>
    public void Show(InsightCurve curve, ulong from, ulong until, (ulong, ulong)? stretch, bool live)
    {
        (_curve, _from, _until, _stretch, _live) = (curve, from, Math.Max(until, from + 1), stretch, live);
        _points = [.. curve.Points.Where(p => p.StartMs >= from && p.StartMs < until)];
        // Two steps of a round number that reach over everything drawn.
        double most = Math.Max(1, Math.Max(_points.Max(p => p.MedianMs) ?? 0, curve.UsualHighMs ?? 0)), unit = Math.Pow(10, Math.Floor(Math.Log10(most / 2)));
        _half = new[] { 1, 2, 2.5, 5, 10 }.Select(n => n * unit).First(n => n * 2 >= most);
        _top = _half * 2;
        AutomationProperties.SetName(this, ProblemWords.Leg(curve.Leg) + " " + (_points.LastOrDefault(p => p.MedianMs is not null)?.MedianMs is { } last ? Format.Ms(last) : "—"));
        Draw();
    }

    private double Wide => Math.Max(1, ActualWidth - Labels);
    private double High => Math.Max(1, ActualHeight - Foot);
    private double X(ulong time) => Wide * Math.Clamp((Math.Max(time, _from) - _from) / (double)(_until - _from), 0, 1);
    private double X(InsightCurvePoint p) => X(p.StartMs + p.DurationMs / 2);
    private double Y(double ms) => 6 + (High - 6) * (1 - Math.Min(ms, _top) / _top);

    private void Draw()
    {
        _plot.Children.Clear();
        _over.Children.Clear();
        if (_curve is null || ActualWidth <= Labels || ActualHeight <= Foot) return;
        void Put(FrameworkElement part, double x, double y)
        {
            Canvas.SetLeft(part, x);
            Canvas.SetTop(part, y);
            _plot.Children.Add(part);
        }
        void Word(string text, double at, double y, double align)
        {
            var word = Build.Text(text, 11, Theme.Caption);
            word.Measure(new(400, 40));
            Put(word, at - word.DesiredSize.Width * align, y);
        }
        if (_curve is { UsualLowMs: { } low, UsualHighMs: { } high }) Put(new Rectangle { Width = Wide, Height = Math.Max(2, Y(low) - Y(high)), Fill = Theme.Fill.Brush }, 0, Y(high));
        foreach (double tick in new[] { 0, _half, _top })
        {
            Put(new Rectangle { Width = Wide, Height = 1, Fill = Theme.Line.Brush }, 0, Math.Round(Y(tick)));
            Word(tick == 0 ? "0" : Format.Ms(tick), Wide + 8, Y(tick) - 8, 0);
        }
        Polyline? line = null;
        Tint? drawn = null;
        for (int i = 0; i < _points.Count; i++)
        {
            var b = _points[i];
            var a = i > 0 ? _points[i - 1] : null;
            if (b.MedianMs is not { } to || a?.MedianMs is not { } from)
            {
                line = null;
                // A time with none beside it draws no line.
                if (b.MedianMs is { } alone && (i == _points.Count - 1 || _points[i + 1].MedianMs is null)) Put(new Ellipse { Width = 3, Height = 3, Fill = Theme.T3.Brush }, X(b) - 1.5, Y(alone) - 1.5);
                continue;
            }
            var tint = In(a) || In(b) ? Theme.Reject : Theme.T3;
            if (line is null || tint != drawn)
            {
                line = new() { Stroke = tint.Brush, StrokeThickness = 1.75, StrokeLineJoin = PenLineJoin.Round, StrokeStartLineCap = PenLineCap.Round, StrokeEndLineCap = PenLineCap.Round };
                line.Points.Add(new(X(a), Y(from)));
                _plot.Children.Add(line);
                drawn = tint;
            }
            line.Points.Add(new(X(b), Y(to)));
        }
        double foot = High + 4;
        Word(Format.HourMinute(_from), 0, foot, 0);
        Word(_live ? "现在" : Format.HourMinute(_until), Wide, foot, 1);
        if (_stretch is { } s && s.From > _from && X(s.From) is var start && start > 54 && start < Wide - 54) Word(Format.HourMinute(s.From), start, foot, 0.5);
    }

    private bool In(InsightCurvePoint p) => _stretch is { } s && p.StartMs + p.DurationMs / 2 is var at && at >= s.From && at < s.Until;

    private void Read(double x)
    {
        _over.Children.Clear();
        if (_points.Where(p => p.MedianMs is not null).MinBy(p => Math.Abs(X(p) - x)) is not { MedianMs: { } ms } point) return;
        double at = X(point), y = Y(ms);
        Canvas.SetLeft(_dot, at - 3);
        Canvas.SetTop(_dot, y - 3);
        _reading.Text = $"{Format.HourMinute(point.StartMs)}  {Format.Ms(ms)}";
        _said.Measure(new(400, 40));
        Canvas.SetLeft(_said, Math.Clamp(at - _said.DesiredSize.Width / 2, 0, Math.Max(0, Wide - _said.DesiredSize.Width)));
        Canvas.SetTop(_said, y > 32 ? y - 28 : y + 8);
        _over.Children.Add(_dot);
        _over.Children.Add(_said);
    }
}
