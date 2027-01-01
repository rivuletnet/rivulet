using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Shapes;
using Windows.System;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>The traffic of the period in bars. Those a problem ran in are marked and carry its name.</summary>
public sealed partial class DayChart : UserControl
{
    private const double Axis = 20, Names = 20;

    private readonly AppContext _app;
    private readonly InsightModel _model;
    private readonly DiscoveryModel _report;
    private readonly Canvas _canvas = new() { Background = Theme.T1.Fade(0).Brush };
    private readonly Canvas _names = new(), _ticks = new() { IsHitTestVisible = false };
    private readonly Rectangle _focus = new() { Fill = Theme.Hover.Brush, RadiusX = 3, RadiusY = 3, Visibility = Visibility.Collapsed }, _zero = new() { Height = 1, Fill = Theme.Line.Brush };
    private readonly List<(Rectangle Down, Rectangle Up)> _bars = [];
    private object? _drawn;
    private double[] _tops = [];
    private double _step = 1;
    private int? _at;
    private Flyout? _open;

    private IReadOnlyList<InsightBar> Bars => _report.Overview?.Bars ?? [];

    public DayChart(AppContext app, InsightModel model)
    {
        (_app, _model, _report) = (app, model, model.Discovery);
        Content = _canvas;
        IsTabStop = true;
        UseSystemFocusVisuals = true;
        CornerRadius = new(4);
        foreach (var part in new UIElement[] { _focus, _zero, _ticks, _names }) _canvas.Children.Add(part);
        SizeChanged += (_, _) => Draw();
        _canvas.PointerMoved += (_, e) => Look(BarAt(e.GetCurrentPoint(_canvas).Position));
        _canvas.PointerExited += (_, _) => Look(null);
        _canvas.Tapped += (_, e) =>
        {
            Focus(FocusState.Pointer);
            if (BarAt(e.GetPosition(_canvas)) is { } i) Tell(i);
        };
        KeyDown += Walk;
        AutomationProperties.SetName(this, L.Get("TrafficChart"));
    }

    private double Plot => Math.Max(0, ActualHeight - Axis);

    private int? BarAt(Windows.Foundation.Point at) => at.X >= 0 && at.Y <= Plot && (int)(at.X / _step) is var i && i < Bars.Count ? i : null;

    public void Fill()
    {
        // Every second something else on the page changes; the bars do once a minute.
        var key = (_report.Overview, string.Join(',', _report.Listed.Select(p => $"{p.Id}:{p.Tone}:{p.LastMs}:{p.EndedMs}")), _report.Selection, _report.Selected?.Id);
        if (key.Equals(_drawn)) return;
        _drawn = key;
        Draw();
    }

    /// <summary>Nothing stands where nothing moved, or nothing was watching yet.</summary>
    private static double High(ulong bytes, double scale) => bytes == 0 ? 0 : Math.Max(1.5, bytes * scale);

    private void Draw()
    {
        var bars = Bars;
        double width = ActualWidth, height = Plot;
        _names.Children.Clear();
        _ticks.Children.Clear();
        while (_bars.Count > bars.Count)
        {
            _canvas.Children.Remove(_bars[^1].Down);
            _canvas.Children.Remove(_bars[^1].Up);
            _bars.RemoveAt(_bars.Count - 1);
        }
        _zero.Visibility = bars.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        Look(null);
        if (bars.Count == 0 || width <= 0 || height <= 0) return;
        while (_bars.Count < bars.Count)
        {
            var bar = (new Rectangle(), new Rectangle());
            _bars.Add(bar);
            // Over the ground of the one that is looked at, under the names.
            _canvas.Children.Insert(2, bar.Item1);
            _canvas.Children.Insert(2, bar.Item2);
        }

        // Both directions share one scale. Uploads hang below the line and always have some room; the names stand above the highest bar.
        _step = width / bars.Count;
        double thick = Math.Max(1, _step - Math.Min(3, _step * 0.22)), most = bars.Max(b => (double)b.DownloadedBytes), sent = bars.Max(b => (double)b.UploadedBytes);
        double room = Math.Max(20, height - Names), below = most + sent > 0 ? Math.Min(room * 0.6, Math.Max(10, room * sent / (most + sent))) : 10;
        double scale = Math.Min((room - below) / Math.Max(1, most), (below - 2) / Math.Max(1, sent)), zero = height - below;
        _tops = [.. bars.Select(b => zero - High(b.DownloadedBytes, scale))];
        _zero.Width = width;
        Canvas.SetTop(_zero, zero);

        var selected = _report.Selected;
        IReadOnlyList<InsightProblem> shown = selected is not null ? [selected] : [.. _report.Listed.Where(p => p.Tone != ProblemTone.Note)];
        var marks = DayMarks.Of(shown, bars, _report.Overview!.UntilMs);
        bool trouble = selected is null || selected.Tone != ProblemTone.Note;
        for (int i = 0; i < bars.Count; i++)
        {
            var (down, up) = _bars[i];
            bool marked = marks.Any(m => i >= m.From && i <= m.To), quiet = selected is not null && !marked;
            double x = _step * i + (_step - thick) / 2, d = High(bars[i].DownloadedBytes, scale), u = High(bars[i].UploadedBytes, scale), round = Math.Min(2.5, thick / 2);
            (down.Width, down.Height, down.RadiusX, down.RadiusY) = (thick, d, Math.Min(round, d / 2), Math.Min(round, d / 2));
            (up.Width, up.Height, up.RadiusX, up.RadiusY) = (thick, u, Math.Min(round, u / 2), Math.Min(round, u / 2));
            down.Fill = (marked && trouble ? Theme.Reject : Theme.DownBar.Fade(quiet ? 0.36 : 1)).Brush;
            up.Fill = Theme.UpBar.Fade(quiet ? 0.32 : 0.9).Brush;
            Canvas.SetLeft(down, x);
            Canvas.SetLeft(up, x);
            Canvas.SetTop(down, zero - d);
            Canvas.SetTop(up, zero + 2);
        }
        Label(marks, shown, trouble, width);
        Tick(bars, width, height);
    }

    private void Label(IReadOnlyList<DayMarks.Mark> marks, IReadOnlyList<InsightProblem> problems, bool trouble, double width)
    {
        var labels = new Dictionary<ulong, Button>();
        foreach (var p in problems)
        {
            var text = Build.Text(_report.Say(p).Title, 12, trouble ? Theme.Warning : Theme.T2, Build.Medium);
            text.MaxWidth = 190;
            var label = Build.Quiet(text, () => _report.Select(_report.Selection == p.Id ? null : p.Id), 4);
            label.Margin = new(0);
            label.Measure(new(400, 40));
            labels[p.Id] = label;
        }
        foreach (var (id, place) in DayMarks.Names(marks, labels.ToDictionary(l => l.Key, l => l.Value.DesiredSize.Width), _tops, _step, width, 18))
        {
            var label = labels[id];
            Canvas.SetLeft(label, place.X);
            Canvas.SetTop(label, place.Y);
            _names.Children.Add(label);
        }
    }

    private void Tick(IReadOnlyList<InsightBar> bars, double width, double height)
    {
        ulong first = bars[0].StartMs, until = bars[^1].StartMs + bars[^1].DurationMs;
        bool days = _report.Span == DiscoverySpan.Days, live = Clock.Now < until + bars[^1].DurationMs;
        void Word(string text, double at, double align)
        {
            var word = Build.Text(text, 11, Theme.Caption);
            word.Measure(new(200, 40));
            Canvas.SetLeft(word, at - word.DesiredSize.Width * align);
            Canvas.SetTop(word, height + 4);
            _ticks.Children.Add(word);
        }
        foreach (var (ms, label) in DayMarks.Ticks(first, until, days, days ? width > 760 ? 1 : 2 : width > 1100 ? 3 : 6))
            if (width * ((ms - first) / (double)(until - first)) is var x && x > 22 && x < width - (live ? 48 : 26)) Word(label, x, 0.5);
        if (live) Word(L.Get("Now"), width, 1);
    }

    // Looking at one

    private void Look(int? at)
    {
        if (at is not null && at >= Bars.Count) at = null;
        _at = at;
        _focus.Visibility = at is null ? Visibility.Collapsed : Visibility.Visible;
        if (at is not { } i || i >= _tops.Length) return;
        _focus.Width = _step;
        _focus.Height = Math.Max(0, Plot - _tops[i] + 3);
        Canvas.SetLeft(_focus, _step * i);
        Canvas.SetTop(_focus, Math.Max(0, _tops[i] - 3));
        AutomationProperties.SetHelpText(this, L.F("RateSummary", When(Bars[i]), Format.Bytes(Bars[i].DownloadedBytes), Format.Bytes(Bars[i].UploadedBytes)));
    }

    private void Walk(object sender, KeyRoutedEventArgs e)
    {
        if (Bars.Count == 0 || !ReferenceEquals(e.OriginalSource, this)) return;
        switch (e.Key)
        {
            case VirtualKey.Left or VirtualKey.Right:
                Look(Math.Clamp(_at is { } last ? last + (e.Key == VirtualKey.Left ? -1 : 1) : Bars.Count - 1, 0, Bars.Count - 1));
                break;
            case VirtualKey.Enter or VirtualKey.Space when _at is { } i:
                Tell(i);
                break;
            case VirtualKey.Escape when _at is not null:
                Look(null);
                break;
            default: return;
        }
        e.Handled = true;
    }

    private static string When(InsightBar bar) => $"{ProblemWords.Day(bar.StartMs, Clock.Now)} {Format.HourMinute(bar.StartMs)} – {Format.HourMinute(bar.StartMs + bar.DurationMs)}";

    /// <summary>Which outbounds carried a bar, and the problems that fell into it.</summary>
    private void Tell(int at)
    {
        const int most = 7;
        var bar = Bars[at];
        ulong now = Clock.Now;
        var ways = bar.Outbounds ?? [];
        var table = new Grid { ColumnSpacing = 14, ColumnDefinitions = { new(), new() { Width = GridLength.Auto }, new() { Width = GridLength.Auto } } };
        void Row(FrameworkElement name, ulong down, ulong up)
        {
            int row = table.RowDefinitions.Count;
            table.RowDefinitions.Add(new() { Height = new(28) });
            table.Children.Add(name.At(row));
            table.Children.Add(Build.Text("↓ " + Format.Bytes(down), 12.5, Theme.DownText).Align(HorizontalAlignment.Right).At(row, 1));
            table.Children.Add(Build.Text("↑ " + Format.Bytes(up), 12.5, Theme.UpText).Align(HorizontalAlignment.Right).At(row, 2));
        }
        foreach (var way in ways.Take(most))
        {
            string name = _app.Store.Summary.Label(way.Outbound);
            Row(Build.Quiet(Build.Text(name), () => Leave(() => _model.Choose([LinkPoint.Exit(way.Outbound, name)])), 8), way.DownloadedBytes, way.UploadedBytes);
        }
        if (ways.Count > most)
        {
            var rest = ways.Skip(most).ToList();
            Row(Build.Text(L.F("Others", rest.Count), 13, Theme.Caption), rest.Aggregate(0UL, (n, w) => n + w.DownloadedBytes), rest.Aggregate(0UL, (n, w) => n + w.UploadedBytes));
        }
        var all = Build.Column(6, Build.Text(When(bar), 13, null, Build.Semibold), ways.Count > 0 ? table : Build.Text(L.Get("NoTraffic"), 13, Theme.Caption));
        var problems = _report.Listed.Where(p => p.StartedMs < bar.StartMs + bar.DurationMs && p.LastMs >= bar.StartMs).Take(4).ToList();
        if (problems.Count > 0) all.Children.Add(Build.Rule().Margin(0, 4, 0, 4));
        foreach (var p in problems)
        {
            var words = _report.Say(p);
            var row = Build.Quiet(Build.Columns("auto,*,auto", 8, p.View(12), Build.Text(words.Title), Build.Text(words.When(now), 12, Theme.Caption)), () => Leave(() => _report.Select(p.Id)), 8);
            row.Height = 28;
            all.Children.Add(row);
        }
        _open = Build.Flyout(320, all);
        _open.Closed += (_, _) => Look(null);
        double x = _step * (at + 0.5);
        _open.ShowAt(_canvas, new Microsoft.UI.Xaml.Controls.Primitives.FlyoutShowOptions
        {
            Position = new(x, Plot), ExclusionRect = new(x - _step / 2, Math.Max(0, _tops[at]), _step, Plot - Math.Max(0, _tops[at])), Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.Bottom,
        });
        Look(at);
    }

    private void Leave(Action next)
    {
        _open?.Hide();
        next();
    }
}
