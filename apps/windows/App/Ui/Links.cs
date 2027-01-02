using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>An app's, a site's or an outbound's icon, all of one size.</summary>
public sealed partial class LinkIcon : Grid
{
    private static readonly Symbol Direct = new("\uE72A"), Refused = new(Symbols.Blocked);
    private readonly AppContext _app;
    private readonly double _size;
    private SiteIcon? _site;
    private AppIcon? _program;
    private Border? _plate;
    private Symbol? _sign;

    public LinkIcon(AppContext app, double size)
    {
        (_app, _size) = (app, size);
        Width = Height = size;
        VerticalAlignment = VerticalAlignment.Center;
    }

    /// <param name="program">An app's program, when its connections told.</param>
    public void Show(LinkPoint point, string? program = null)
    {
        FrameworkElement shown;
        switch (point.Axis)
        {
            case FlowAxis.Source:
                _program ??= new(_size);
                _program.Show(point.Key.Kind, program ?? point.Key.Name);
                shown = _program;
                break;
            case FlowAxis.Site:
                _site ??= new(_app.Icons, _size);
                _site.Show(point.Title, Flows.IconOf(point.Key.Name));
                shown = _site;
                break;
            default:
                var sign = point.Key == LinkKey.Refused ? Refused : _app.Store.Summary.Find(point.Key.Name)?.Role == Role.Direct ? Direct : Signs.Node;
                _plate ??= new() { CornerRadius = new(_size * 0.24) };
                if (sign != _sign)
                {
                    _sign = sign;
                    var tint = sign == Refused ? Theme.Reject : Theme.AccentText;
                    _plate.Background = tint.Fade(0.13, 0.18).Brush;
                    _plate.Child = sign.View(_size * (sign == Signs.Node ? 0.6 : 0.5), tint).Align(HorizontalAlignment.Center);
                }
                shown = _plate;
                break;
        }
        if (Children.Count == 1 && Children[0] == shown) return;
        Children.Clear();
        Children.Add(shown);
    }
}

/// <summary>What a problem or a condition is marked with, everywhere.</summary>
public static class Marks
{
    public static Tint Tint(ProblemTone tone) => tone switch { ProblemTone.Failing => Theme.Danger, ProblemTone.Slow => Theme.Reject, _ => Theme.T3 };
    /// <summary>The same for words.</summary>
    public static Tint Words(ProblemTone tone) => tone == ProblemTone.Slow ? Theme.Warning : Tint(tone);
    public static ProblemTone Tone(InsightCondition condition) => condition switch { InsightCondition.Failing => ProblemTone.Failing, InsightCondition.Slow => ProblemTone.Slow, _ => ProblemTone.Note };

    public static Symbol Of(InsightProblem p) => p.Tone switch
    {
        ProblemTone.Failing => Symbol.ErrorFilled,
        _ when p.Kind == InsightProblemKind.CaptivePortal => Symbol.Open,
        ProblemTone.Slow => Symbol.WarningFilled,
        _ when p.Switch is not null => Signs.Group,
        _ => Symbol.Info,
    };

    public static Symbol Of(InsightCondition condition) => condition == InsightCondition.Failing ? Symbol.ErrorFilled : Symbol.WarningFilled;

    public static FrameworkElement View(this InsightProblem p, double size) => Of(p).View(size, Tint(p.Tone));
}

/// <summary>An app, a site or an outbound in a list, with what is to be said of it there.</summary>
public sealed record LinkLine(LinkPoint Point)
{
    /// <summary>It is the one in use.</summary>
    public bool Strong { get; init; }
    /// <summary>Its hosts that were not reached.</summary>
    public Troubled? Troubled { get; init; }
    public InsightCondition Condition { get; init; } = InsightCondition.Fine;
    /// <summary>What to say of the condition, where a word for its kind does not do.</summary>
    public string? Said { get; init; }
    /// <summary>Said instead of the condition's own words.</summary>
    public string? Note { get; init; }
    /// <summary>The figure at the end, `—` for one that is not known.</summary>
    public string? Value { get; init; }
    /// <summary>What it takes, on a rail whose end is `Limit`.</summary>
    public InsightMeasure? Time { get; init; }
    public double Limit { get; init; }
    public bool Slow { get; init; }
    /// <summary>What it moved, on a rail whose end is `Limit`.</summary>
    public (ulong Down, ulong Up)? Bytes { get; init; }
    public string? Program { get; init; }
}

/// <param name="Icon">The icon's size; none when 0.</param>
/// <param name="Meter">The rail's width; none when 0.</param>
/// <param name="Marks">Shows a condition as a mark, not in words.</param>
/// <param name="End">What it leaves free at its end.</param>
public sealed record LinkLook(double Height, double Icon, double Value = 0, double Meter = 0, bool Marks = false, double End = 10);

public sealed partial class LinkRow : Grid, IRow<LinkLine>
{
    private readonly LinkLook _look;
    private readonly LinkIcon? _icon;
    private readonly TextBlock _name = Build.Text().Whole(), _hosts = Build.Text("", 12), _note = Build.Text("", 12), _value = Build.Text();
    private readonly FontIcon _mark = new() { FontSize = 12, IsTextScaleFactorEnabled = false };
    private readonly Meter? _meter;
    private readonly Border? _down, _up;

    public LinkRow(AppContext app, LinkLook look, bool bytes = false)
    {
        _look = look;
        Height = look.Height;
        if (look.Icon > 0) _icon = new(app, look.Icon);
        _value.HorizontalAlignment = HorizontalAlignment.Right;
        _value.MinWidth = look.Value;
        _value.TextAlignment = TextAlignment.Right;
        var parts = new List<FrameworkElement>();
        if (_icon is not null) parts.Add(_icon);
        parts.AddRange([_name, Build.Row(6, _mark, _hosts, _note), _value]);
        string widths = (_icon is null ? "" : "auto,") + "*,auto,auto";
        if (look.Meter > 0)
        {
            widths += ",auto";
            if (bytes)
            {
                _down = new() { Height = 5, CornerRadius = new(2), Background = Theme.DownBar.Brush };
                _up = new() { Height = 5, CornerRadius = new(2), Background = Theme.UpBar.Brush };
                parts.Add(Build.Row(2, _down, _up).Sized(look.Meter + 4));
            }
            else parts.Add(_meter = new(look.Meter));
        }
        Children.Add(Build.Columns(widths, look.Icon >= 24 ? 11 : 9, [.. parts]).Margin(10, 0, look.End, 0));
    }

    public void Show(LinkLine line)
    {
        _icon?.Show(line.Point, line.Program);
        _name.Text = line.Point.Title;
        _name.FontWeight = line.Strong ? Build.Semibold : Microsoft.UI.Text.FontWeights.Normal;
        bool bad = line.Condition is InsightCondition.Failing or InsightCondition.Slow;
        var tone = Marks.Tone(line.Condition);
        string? said = bad ? line.Said ?? ProblemWords.Said(line.Condition, line.Point.Axis) : null;
        // Its hosts are told of where no listed problem marks it.
        var troubled = bad ? null : line.Troubled;
        _mark.Visibility = troubled is not null || bad && _look.Marks ? Visibility.Visible : Visibility.Collapsed;
        _mark.Glyph = (troubled is null ? Marks.Of(line.Condition) : Symbol.Error).Font;
        _mark.Foreground = _hosts.Foreground = (troubled is null ? Marks.Tint(tone) : Theme.Caption).Brush;
        if (_mark.Visibility == Visibility.Visible) _mark.Tip(troubled?.Words ?? said);
        _hosts.Text = troubled?.Hosts.ToString() ?? "";
        _hosts.Visibility = troubled is not null ? Visibility.Visible : Visibility.Collapsed;
        _note.Text = line.Note ?? (troubled is not null || _look.Marks ? null : said) ?? "";
        _note.Foreground = (bad ? Marks.Words(tone) : Theme.Caption).Brush;
        _note.Visibility = _note.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        Build.Figure(_value, line.Value ?? "", 11, null, " ");
        _value.Foreground = (line.Value == "—" ? Theme.T4 : Theme.T1).Brush;
        _value.Visibility = line.Value is null ? Visibility.Collapsed : Visibility.Visible;
        _meter?.Show(line.Time?.NowMs, line.Time?.UsualMs, line.Limit, line.Slow ? Theme.Reject : Theme.LegNode);
        if (_meter is not null) _meter.Opacity = line.Time is null ? 0 : 1;
        if (_down is not null && line.Bytes is { } moved)
        {
            _down.Width = Math.Max(1.5, _look.Meter * moved.Down / line.Limit);
            _up!.Width = Math.Max(1.5, _look.Meter * moved.Up / line.Limit);
        }
        AutomationProperties.SetName(this, string.Join(L.Get("Comma"), new[] { line.Point.Title, troubled?.Words ?? said, line.Note, line.Value }.Where(s => !string.IsNullOrEmpty(s))));
        if (line.Bytes is { } b) ToolTipService.SetToolTip(this, $"↓ {Format.Bytes(b.Down)}  ↑ {Format.Bytes(b.Up)}");
    }
}

/// <summary>A short list of them inside something that scrolls as a whole. Each is a button.</summary>
public sealed partial class LinkLines(AppContext app, LinkLook look) : StackPanel
{
    private readonly List<(Button Button, LinkRow Row, LinkLine Line)> _made = [];

    public event Action<LinkLine>? Clicked;

    public void Show(IReadOnlyList<LinkLine> lines)
    {
        for (int i = 0; i < lines.Count; i++)
        {
            if (i < _made.Count)
            {
                if (_made[i].Line == lines[i]) continue;
                _made[i] = _made[i] with { Line = lines[i] };
            }
            else
            {
                int at = i;
                var row = new LinkRow(app, look);
                var button = Build.Quiet(row, () => Clicked?.Invoke(_made[at].Line), 0);
                _made.Add((button, row, lines[i]));
                Children.Add(button);
            }
            _made[i].Row.Show(lines[i]);
            _made[i].Button.Named(AutomationProperties.GetName(_made[i].Row));
        }
        while (_made.Count > lines.Count)
        {
            Children.RemoveAt(_made.Count - 1);
            _made.RemoveAt(_made.Count - 1);
        }
    }
}

/// <summary>Buttons side by side, on more lines when they do not fit. Words between them stand on the buttons' middle.</summary>
public sealed partial class Wrap : Panel
{
    /// <summary>The room between two in a line, and between two lines.</summary>
    public (double Across, double Down) Gap { get; init; } = (8, 8);

    private Windows.Foundation.Size Lay(double width, bool arrange)
    {
        double x = 0, y = 0, line = 0, widest = 0;
        var laid = new List<(UIElement Child, double X)>();
        void End()
        {
            if (arrange) foreach (var (child, at) in laid) child.Arrange(new(at, y, Math.Min(child.DesiredSize.Width, width), line));
            laid.Clear();
            (x, y, line) = (0, y + line + Gap.Down, 0);
        }
        foreach (var child in Children)
        {
            var size = child.DesiredSize;
            if (size.Width == 0) continue;
            if (x > 0 && x + size.Width > width) End();
            laid.Add((child, x));
            line = Math.Max(line, size.Height);
            widest = Math.Max(widest, x + size.Width);
            x += size.Width + Gap.Across;
        }
        End();
        return new(Math.Min(widest, width), Math.Max(0, y - Gap.Down));
    }

    protected override Windows.Foundation.Size MeasureOverride(Windows.Foundation.Size room)
    {
        foreach (var child in Children) child.Measure(room);
        return Lay(room.Width, false);
    }

    protected override Windows.Foundation.Size ArrangeOverride(Windows.Foundation.Size room)
    {
        Lay(room.Width, true);
        return room;
    }
}

/// <summary>A part of a page that is made again only when what it shows is another.</summary>
public sealed partial class Part : Grid
{
    private object? _key;

    public void Show(object key, Func<UIElement?> make)
    {
        if (Equals(key, _key)) return;
        _key = key;
        Children.Clear();
        if (make() is { } made) Children.Add(made);
        Visibility = Children.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
    }
}

/// <param name="Up">An arrow before the value, for a direction.</param>
/// <param name="After">Said after the value, more quietly.</param>
public sealed record Fact(string Name, string Value, Tint? Tint = null, bool? Up = null, string? After = null);

/// <summary>Names and their values in two columns. Values change in place.</summary>
public sealed partial class FactList : Grid
{
    private readonly List<(Fact Fact, TextBlock Name, TextBlock Value)> _shown = [];
    private readonly double _size;

    public FactList(double size, double spacing)
    {
        _size = size;
        (ColumnSpacing, RowSpacing) = (14, spacing);
        ColumnDefinitions.Add(new() { Width = GridLength.Auto, MaxWidth = 160 });
        ColumnDefinitions.Add(new());
    }

    public void Show(IReadOnlyList<Fact> facts)
    {
        Visibility = facts.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        while (_shown.Count > facts.Count)
        {
            var last = _shown[^1];
            Children.Remove(last.Name);
            Children.Remove(last.Value);
            RowDefinitions.RemoveAt(_shown.Count - 1);
            _shown.RemoveAt(_shown.Count - 1);
        }
        for (int i = 0; i < facts.Count; i++)
        {
            var fact = facts[i];
            if (i == _shown.Count)
            {
                var row = (fact, Build.Text("", _size, Theme.Caption).At(i), Build.Text("", _size).Whole().At(i, 1));
                _shown.Add(row);
                RowDefinitions.Add(new() { Height = GridLength.Auto });
                Children.Add(row.Item2);
                Children.Add(row.Item3);
            }
            else if (_shown[i].Fact == fact) continue;
            var (_, name, value) = _shown[i] = _shown[i] with { Fact = fact };
            name.Text = fact.Name;
            value.Inlines.Clear();
            if (fact.Up is { } up) value.Inlines.Add(new Microsoft.UI.Xaml.Documents.Run { Text = up ? "↑ " : "↓ ", Foreground = (up ? Theme.UpText : Theme.DownText).Brush });
            value.Inlines.Add(new Microsoft.UI.Xaml.Documents.Run { Text = fact.Value });
            if (fact.After is { } after) value.Inlines.Add(new Microsoft.UI.Xaml.Documents.Run { Text = "  " + after, Foreground = Theme.Caption.Brush });
            value.Foreground = (fact.Tint ?? Theme.T1).Brush;
        }
    }
}
