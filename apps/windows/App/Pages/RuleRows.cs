using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Shapes;
using Rivulet.Control;
using Windows.Foundation;
using Windows.System;

namespace Rivulet.App;

/// <summary>A text and what stands right after it: the text is cut short before anything of that is.</summary>
public sealed partial class Led : Panel
{
    private const double Gap = 7;

    private static bool Shows(UIElement child) => child.Visibility == Visibility.Visible;

    protected override Size MeasureOverride(Size room)
    {
        double left = room.Width, high = 0;
        foreach (var child in Children.Skip(1))
        {
            // Also one that is hidden: only what was measured says so when it shows.
            child.Measure(new(double.PositiveInfinity, room.Height));
            if (!Shows(child)) continue;
            left -= child.DesiredSize.Width + Gap;
            high = Math.Max(high, child.DesiredSize.Height);
        }
        Children[0].Measure(new(Math.Max(0, left), room.Height));
        double all = Children[0].DesiredSize.Width + Children.Skip(1).Where(Shows).Sum(c => c.DesiredSize.Width + Gap);
        return new(Math.Min(all, room.Width), Math.Max(high, Children[0].DesiredSize.Height));
    }

    protected override Size ArrangeOverride(Size room)
    {
        double x = 0;
        foreach (var child in Children)
        {
            if (!Shows(child)) continue;
            child.Arrange(new(x, 0, child.DesiredSize.Width, room.Height));
            x += child.DesiredSize.Width + Gap;
        }
        return room;
    }
}

/// <summary>A line of the rules: a rule, or what is written between two.</summary>
public sealed partial class RuleLine(RulesModel model) : Grid, IRow<RuleRow>
{
    private RuleCells? _rule;
    private RuleSeam? _seam;

    public void Show(RuleRow row)
    {
        FrameworkElement shown;
        if (row.Seam is { } seam)
        {
            shown = _seam ??= new(model);
            _seam.Show(seam);
        }
        else
        {
            shown = _rule ??= new(model);
            _rule.Show(row);
        }
        AutomationProperties.SetName(this, AutomationProperties.GetName(shown));
        if (Children.Count == 1 && Children[0] == shown) return;
        Children.Clear();
        Children.Add(shown);
    }

    /// <summary>The comment written here has the keys again.</summary>
    public void Take() => _seam?.Take();
}

/// <summary>A rule: its place, what it matches, where it sends, what it caught.</summary>
public sealed partial class RuleCells : Grid
{
    public const double High = 52, Before = 54, After = 20;
    /// <summary>What it says is this high; over and under it is room, and hardly any towards its own comment.</summary>
    private const double Said = 36, Room = (High - Said) / 2, Near = 1;
    /// <summary>The shortest bar is still longer than it is high.</summary>
    private const double Least = 7;

    private readonly RulesModel _model;
    private readonly TextBlock _number = Build.Text("", 12, Theme.T3), _name = Build.Text("", 13.5).Whole(), _condition = Build.Text("", 12, Theme.Caption).Whole(), _until = Build.Text("", 12, Theme.Temporary.Mix(Theme.T1, 0.45, 0)),
        _target = Build.Text("", 13.5).Whole(), _hits = Build.Text("", 13.5), _last = Build.Text("", 12, Theme.Caption);
    private readonly FrameworkElement _off = Build.Mark(Symbol.Pause, 10, Theme.T3).Tip(L.Get("Disabled")), _rest = Symbol.Rest.View(14, Theme.T3);
    private readonly Rectangle _bar = new() { Height = 4, RadiusX = 2, RadiusY = 2, Fill = Theme.DownBar.Brush, HorizontalAlignment = HorizontalAlignment.Left };
    private readonly Border _mark = new() { IsHitTestVisible = false, Background = Theme.Accent.Fade(0.1, 0.16).Brush, CornerRadius = new(4), Margin = new(4, 1, 4, 1) };
    private readonly Border _line = new() { Height = 1, Background = Theme.Line.Brush, VerticalAlignment = VerticalAlignment.Bottom, Margin = new(Before, 0, After, 0) };
    private readonly Grid _row;
    private readonly StackPanel _names, _passing;
    private readonly Grid _place;
    private readonly Grid? _figures, _rail;
    // What was found about the rule: over it the pointer reads why, and a press says it as well.
    private readonly Button _trouble;
    private RuleTrouble? _found;
    private double _share, _room = -1;

    public RuleCells(RulesModel model)
    {
        _model = model;
        Height = High;
        _number.HorizontalAlignment = HorizontalAlignment.Right;
        _trouble = Build.IconButton(Symbol.Warning, "", null, 12, 20);
        _trouble.Click += (_, _) => new Flyout { Content = Build.Wrapping(_found!.Words, 13), Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.Bottom }.ShowAt(_trouble);
        _passing = Build.Row(4, Symbol.Clock.View(12, Theme.Temporary.Mix(Theme.T1, 0.45, 0)), _until);
        _passing.VerticalAlignment = VerticalAlignment.Center;
        var title = new Led { Children = { _name, _off, _trouble, _passing } };
        _names = Build.Column(1, title, _condition);
        _hits.HorizontalAlignment = _last.HorizontalAlignment = HorizontalAlignment.Right;
        _place = new Grid { Children = { _number, _rest.Align(HorizontalAlignment.Right) } };
        // What a rule caught is only known of the configuration in use.
        if (model.Runs)
        {
            _rail = new Grid { VerticalAlignment = VerticalAlignment.Center, Children = { new Rectangle { Height = 4, RadiusX = 2, RadiusY = 2, Fill = Theme.Rail.Brush }, _bar } };
            // The bar is in line with the number it is of.
            _figures = Build.Columns("64,76", 14, _rail, _hits);
            _figures.RowSpacing = 1;
            _figures.RowDefinitions.Add(new() { Height = GridLength.Auto });
            _figures.RowDefinitions.Add(new() { Height = GridLength.Auto });
            Grid.SetRow(_last, 1);
            Grid.SetColumnSpan(_last, 2);
            _figures.Children.Add(_last);
            _row = Build.Columns("24,1.6*,*,auto", 14, _place, _names, _target, _figures);
        }
        else _row = Build.Columns("24,1.6*,*", 14, _place, _names, _target);
        Children.Add(_mark);
        Children.Add(_row);
        Children.Add(_line);
        // The default is nothing to choose or to drag.
        PointerPressed += (_, e) => e.Handled = _rest.Visibility == Visibility.Visible;
    }

    /// <summary>With a panel beside the list what it says comes first: the figures come closer together, by and by as the list gets narrower.</summary>
    protected override Size MeasureOverride(Size room)
    {
        if (_model.Runs && room.Width != _room && !double.IsInfinity(room.Width))
        {
            _room = room.Width;
            double wide = Math.Clamp((_room - 480) / 240, 0, 1);
            _row.ColumnSpacing = _figures!.ColumnSpacing = 10 + 4 * wide;
            _figures.ColumnDefinitions[0].Width = new(40 + 24 * wide);
            _figures.ColumnDefinitions[1].Width = new((58 + 18 * wide) * Math.Max(1, Build.TextScale));
            // The names stay where they are, and where what is written over them is.
            _row.ColumnDefinitions[0].Width = new(24 + 14 - _row.ColumnSpacing);
            Bar();
        }
        return base.MeasureOverride(room);
    }

    private void Bar() => _bar.Width = _share > 0 && _figures is not null ? Least + (_figures.ColumnDefinitions[0].Width.Value - Least) * _share : 0;

    private static void Shown(UIElement element, bool on) => element.Visibility = on ? Visibility.Visible : Visibility.Collapsed;

    /// <summary>Its room over and under. A comment comes as close to a name alone as to one with a line under it: all of the row is on its first line then.</summary>
    private void Fit(RuleRow row, bool alone, bool two)
    {
        bool first = alone && row.Over && !row.Under;
        double top = row.Over ? Near : Room, bottom = row.Under ? alone ? 0 : Near : Room, said = first && (_figures is null || !two) ? Said / 2 : Said;
        Height = top + said + bottom;
        _row.Margin = new(16, top, After, bottom);
        foreach (var part in new FrameworkElement?[] { _place, _names, _target, _figures })
            if (part is not null) part.VerticalAlignment = first ? VerticalAlignment.Top : VerticalAlignment.Center;
        // Smaller letters stand on the same line.
        _place.Margin = new(0, first ? 1.5 : 0, 0, 0);
        if (_figures is not null) _figures.Margin = new(0, first && !two ? 1.5 : 0, 0, 0);
    }

    public void Show(RuleRow row)
    {
        var rule = row.Origin?.Rule;
        bool off = rule is { } r && RuleText.Disabled(r);
        string name = rule is { } n ? RuleText.Title(n) : L.Get("Default"), second = (rule is { } s ? RuleText.Second(s, row.Beside, _model.AllSets) : L.Get("ConnectionsThatMatchNoneOfTheRules")) ?? "";
        _number.Text = row.Origin is not null ? $"{row.Place + 1}" : "";
        Shown(_rest, row.IsDefault);
        _name.Text = name;
        // Only what its author wrote has code in it.
        bool written = row.Beside is not null && second == row.Beside;
        if (written) Build.Written(_condition, second); else _condition.Text = second;
        Shown(_condition, second.Length > 0);
        Shown(_off, off);
        Shown(_trouble, row.Trouble is not null);
        if (row.Trouble is { } trouble && trouble != _found)
        {
            _found = trouble;
            _trouble.Content = (trouble.Never ? Symbol.Warning : Symbol.Info).View(12, trouble.Never ? Theme.Warning : Theme.Caption);
            _trouble.Tip(trouble.Words);
        }
        bool temporary = row.Origin?.Overlay is not null;
        Shown(_passing, temporary);
        _until.Text = row.Origin?.Overlay?.ExpiresAtMs is { } until ? Format.Left(until, Clock.Now) : L.Get("TemporaryLabel");
        _target.Text = _model.Target(rule);
        _target.Foreground = (rule is { } x && RuleText.Rejects(x) ? Theme.Warning : _model.IsDirect(rule) ? Theme.Ok.Mix(Theme.T1, 0.3, 0.1) : Theme.T1).Brush;
        // Not read yet is not none, and none is said in words alone.
        bool caught = row.Hits > 0 || row.LastHit is not null;
        _hits.Text = caught && row.Hits is { } hits ? Format.Count(hits) : "";
        _last.Text = row.LastHit is { } last ? Format.Ago(last, Clock.Now) : row.Hits == 0 ? L.Get("NeverMatched") : "";
        Shown(_hits, caught);
        Shown(_last, _last.Text.Length > 0);
        if (_rail is not null) Shown(_rail, caught && row.Hits is not null);
        _share = row.Hits is > 0 and var h ? (double)h / _model.MostHits : 0;
        Bar();
        _row.Opacity = off ? 0.45 : 1;
        Shown(_mark, row.Matched);
        Shown(_line, row.Parted);
        Fit(row, second.Length == 0, caught || row.Hits is null);
        AutomationProperties.SetName(this, string.Join(L.Get("Comma"), new[] { _number.Text, name, written ? RuleLayout.Read(second) : second, _target.Text, off ? L.Get("Disabled") : "", temporary ? L.Get("Temporary") + _until.Text : "", row.Trouble?.Words, _hits.Text.Length > 0 ? L.F("HitCount", _hits.Text) : _last.Text }.Where(t => !string.IsNullOrEmpty(t))));
    }
}

/// <summary>What lies between two rules that do not stand together: what is written below the upper ones, close under them, a line and a space, and what is written above the lower ones, close over them. Written where it shows.</summary>
public sealed partial class RuleSeam : StackPanel
{
    private readonly RuleNote _below, _above;
    /// <summary>From the line to a comment over rules, and from one under them to the line.</summary>
    private const double Apart = 15, Below = 7;
    private readonly Border _line = new() { Height = 1, Background = Theme.Line.Brush, Margin = new(RuleCells.Before, 0, RuleCells.After, 0) };

    public RuleSeam(RulesModel model)
    {
        (_below, _above) = (new(model, NoteSide.Below), new(model, NoteSide.Above));
        foreach (var part in new FrameworkElement[] { _below, _line, _above }) Children.Add(part);
        // It is nothing to choose or to drag.
        Background = Theme.T1.Fade(0).Brush;
        PointerPressed += (_, e) => e.Handled = true;
        Tapped += (_, e) => e.Handled = true;
        DoubleTapped += (_, e) => e.Handled = true;
    }

    public void Show(RuleLayout.Seam seam)
    {
        _below.Show(seam.At, seam.Below, false);
        _above.Show(seam.At, seam.Above, seam.Spaced);
        _line.Visibility = _below.Visibility;
        _below.Margin = new(RuleCells.Before, 0, RuleCells.After, Below);
        _above.Margin = new(RuleCells.Before, seam.At == 0 ? 4 : seam.Above is null && !_above.Writes ? 1 : Apart, RuleCells.After, 0);
        AutomationProperties.SetName(this, string.Join(L.Get("Comma"), new[] { seam.Below, seam.Above }.OfType<string>().Select(RuleLayout.Read)));
    }

    public void Take()
    {
        _below.Take();
        _above.Take();
    }
}

/// <summary>A comment in two lines at most, which a click opens for writing in its place; where there is none, a word that says so shows under the pointer.</summary>
public sealed partial class RuleNote : Grid
{
    private const double Text = 11, Inset = 3, Least = 22, Bare = 16;

    private readonly RulesModel _model;
    private readonly NoteSide _side;
    private readonly TextBlock _plain = Build.Text("", Text, Theme.Caption), _words = Build.Text("", Text, Theme.Caption);
    private readonly Button _open;
    private Grid? _writing;
    private TextBox? _box;
    private TextBlock? _wrong;
    private ProgressRing? _busy;
    private StackPanel? _ways;
    private int _at;
    private string? _whole;
    private bool _none;

    public bool Writes { get; private set; }

    public RuleNote(RulesModel model, NoteSide side)
    {
        (_model, _side) = (model, side);
        _open = Build.Quiet(_words, () => _model.Note(_side, _at));
        _open.Padding = new(6, Inset, 6, Inset);
        _open.HorizontalAlignment = HorizontalAlignment.Left;
        (_open.MinWidth, _open.MinHeight) = (120, Least);
        _plain.Margin = new(0, Inset, 0, Inset);
        foreach (var said in new[] { _plain, _words })
        {
            (said.TextWrapping, said.MaxLines) = (TextWrapping.Wrap, 2);
            said.IsTextTrimmedChanged += (_, _) => Tell();
        }
        _open.PointerEntered += (_, _) => Motion.Fade(_words, 1, 0.12);
        _open.PointerExited += (_, _) => Motion.Fade(_words, _none ? 0 : 1, 0.12);
        _open.GotFocus += (_, _) => _words.Opacity = 1;
        _open.LostFocus += (_, _) => _words.Opacity = _none ? 0 : 1;
        Children.Add(_plain);
        Children.Add(_open);
    }

    /// <param name="room">There is a space, where one can be written.</param>
    public void Show(int at, string? text, bool room)
    {
        _at = at;
        var note = _model.Noting is { } n && n.Side == _side && n.At == at ? n : null;
        Writes = note is not null;
        bool open = _model.CanNote(_side, at), none = text is null;
        Visibility = Writes || !none || room ? Visibility.Visible : Visibility.Collapsed;
        _plain.Visibility = !Writes && !open ? Visibility.Visible : Visibility.Collapsed;
        _open.Visibility = !Writes && open ? Visibility.Visible : Visibility.Collapsed;
        if (_writing is not null) _writing.Visibility = Writes ? Visibility.Visible : Visibility.Collapsed;
        if (Writes) Write(note!);
        else if (_box is not null) _box.Tag = null;
        string said = RuleLayout.OneLine(text) ?? "";
        Build.Written(_plain, said);
        Build.Written(_words, none ? Words.Text(TextTable.Message, "rule.add_note") : said);
        _words.Foreground = (none ? Theme.Faint : Theme.Caption).Brush;
        if (_none != none)
        {
            _none = none;
            // Where nothing is written the space is as high as the word that offers it.
            double inset = none ? 0 : Inset;
            (_open.Padding, _plain.Margin) = (new(6, inset, 6, inset), new(0, inset, 0, inset));
            _open.MinHeight = none ? Bare : Least;
            _words.Opacity = none ? 0 : 1;
        }
        _whole = text;
        Tell();
        _open.Named(none ? _words.Text : L.F("CommaPair", Words.Text(TextTable.Message, "rule.edit_note"), RuleLayout.Read(said)));
    }

    /// <summary>Tells the whole of it while it is cut short or its lines are run together.</summary>
    private void Tell()
    {
        foreach (var (over, words) in new (FrameworkElement, TextBlock)[] { (_open, _words), (_plain, _plain) })
            ToolTipService.SetToolTip(over, _whole is { } whole && (whole.Contains('\n') || words.IsTextTrimmed) ? RuleLayout.Read(whole) : null);
    }

    public void Take()
    {
        if (Writes) _box?.Focus(FocusState.Programmatic);
    }

    private void Write(RuleNoting note)
    {
        if (_writing is null) Children.Add(_writing = Editor());
        if (!ReferenceEquals(_box!.Tag, note))
        {
            _box.Tag = note;
            _box.Text = note.Text;
            // Written on where it ends.
            _box.SelectionStart = _box.Text.Length;
            if (_box.IsLoaded) DispatcherQueue.TryEnqueue(Take);
        }
        bool busy = _model.Saving;
        _box.IsReadOnly = busy;
        _busy!.IsActive = busy;
        _wrong!.Text = note.Error ?? "";
        _wrong.Visibility = note.Error is null ? Visibility.Collapsed : Visibility.Visible;
        ToolTipService.SetToolTip(_wrong, note.Error);
        foreach (var way in _ways!.Children.OfType<Button>()) way.IsEnabled = !busy;
    }

    private Grid Editor()
    {
        _box = new TextBox
        {
            FontSize = Text, AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, IsSpellCheckEnabled = false, MinHeight = Least, MinWidth = 0, Padding = new(6, Inset + 1, 6, Inset - 1), BorderThickness = new(0), MaxHeight = 200,
            PlaceholderText = Words.Text(TextTable.Message, "rule.add_note"), VerticalAlignment = VerticalAlignment.Top,
        }.Watched().Named(Words.Text(TextTable.Message, "rule.edit_note"));
        foreach (string state in new[] { "", "PointerOver", "Focused" }) _box.Resources["TextControlBackground" + state] = Theme.Fill.Brush;
        _box.Resources["TextControlBorderThemeThicknessFocused"] = new Thickness(0);
        _box.TextChanged += (_, _) => { if (Writes) _model.Write(_box.Text); };
        _box.PreviewKeyDown += (_, e) =>
        {
            if (Composing.IsActive) return;
            if (e.Key == VirtualKey.Escape)
            {
                e.Handled = true;
                _model.DiscardNote();
            }
            else if (e.Key == VirtualKey.Enter)
            {
                e.Handled = true;
                if (!Build.Down(VirtualKey.Menu) && !Build.Down(VirtualKey.Shift)) _ = _model.SaveNote();
                else if (!_box.IsReadOnly)
                {
                    int at = _box.SelectionStart;
                    _box.SelectedText = "\r";
                    (_box.SelectionStart, _box.SelectionLength) = (at + 1, 0);
                }
            }
        };
        // Keys a box has no use for, at the end of its text, would go on to the list and choose another rule.
        _box.KeyDown += (_, e) => e.Handled |= e.Key is VirtualKey.Home or VirtualKey.End or VirtualKey.Up or VirtualKey.Down or VirtualKey.PageUp or VirtualKey.PageDown;
        _box.Loaded += (_, _) => Take();
        _box.LostFocus += (_, _) => DispatcherQueue.TryEnqueue(() =>
        {
            // Not when another window, a menu or the question itself has the keys.
            if (Writes && XamlRoot is { } root && EditorDialog.CanOpen(this) && FocusManager.GetFocusedElement(root) is DependencyObject now && now != _box && !Within(now, _writing!)) _model.LeaveNote();
        });
        static Button Small(string text, Action act, bool main = false)
        {
            var button = new Button { Content = text, FontSize = 12, Height = 22, MinHeight = 0, MinWidth = 0, Padding = new(9, 0, 9, 1), AllowFocusOnInteraction = false };
            if (main) button.Style = Build.Style("AccentButtonStyle");
            button.Click += (_, _) => act();
            return button;
        }
        _wrong = Build.Text("", 11.5, Theme.Danger);
        _wrong.MaxWidth = 200;
        _busy = new() { Width = 14, Height = 14, MinWidth = 0, MinHeight = 0, IsActive = false };
        _ways = Build.Row(6, _wrong, _busy, Small(L.Get("DonTSave"), _model.DiscardNote), Small(L.Get("Save"), () => _ = _model.SaveNote(), true));
        _ways.VerticalAlignment = VerticalAlignment.Top;
        // They take no height, so nothing moves when they come.
        double past = _side == NoteSide.Below ? 2 : -1;
        _ways.Margin = new(0, past, 0, -11 - past);
        return Build.Columns("*,auto", 10, _box, _ways).Margin(-6, 0, 0, 0);
    }

    private static bool Within(DependencyObject? at, DependencyObject of)
    {
        while (at is not null && at != of) at = Microsoft.UI.Xaml.Media.VisualTreeHelper.GetParent(at);
        return at is not null;
    }
}

/// <summary>A rule set: what it is and how much of it, and when that last changed, or why it did not.</summary>
public sealed partial class RuleSetCells : Grid, IRow<RuleSetStatus>
{
    private readonly RulesModel _model;
    private readonly TextBlock _name = Build.Text("", 13.5).Whole(), _line = Build.Text("", 12, Theme.Caption).Whole(), _state = Build.Text("", 12, Theme.Caption).Whole();
    private readonly Button _update;
    private readonly ProgressRing _busy = new() { Width = 14, Height = 14, MinWidth = 0, MinHeight = 0 };
    private RuleSetStatus? _set;

    public RuleSetCells(RulesModel model)
    {
        _model = model;
        Height = RuleCells.High;
        _update = Build.IconButton(Symbol.Refresh, L.Get("UpdateAction"), () => { if (_set is { } set) _ = _model.Update(set.Name); }, 13, 28);
        // It comes with the pointer.
        _update.Opacity = 0;
        PointerEntered += (_, _) => Motion.Fade(_update, 1, 0.12);
        PointerExited += (_, _) => Motion.Fade(_update, 0, 0.12);
        _update.GotFocus += (_, _) => _update.Opacity = 1;
        _update.LostFocus += (_, _) => _update.Opacity = 0;
        var names = Build.Column(1, _name, _line);
        names.VerticalAlignment = VerticalAlignment.Center;
        _state.HorizontalAlignment = HorizontalAlignment.Right;
        var row = Build.Columns("1.4*,30,*", 12, names, new Grid { Children = { _update, _busy } }, _state);
        // Where the rules' names stand.
        row.Margin = new(RuleCells.Before, 0, RuleCells.After, 0);
        Background = Theme.T1.Fade(0).Brush;
        Children.Add(row);
        Children.Add(new Border { Height = 1, Background = Theme.Line.Brush, VerticalAlignment = VerticalAlignment.Bottom, Margin = new(RuleCells.Before, 0, RuleCells.After, 0) });
    }

    public void Show(RuleSetStatus set)
    {
        _set = set;
        bool remote = set.Type == RuleSetType.Remote && _model.Runs, busy = _model.IsUpdating(set.Name);
        _name.Text = set.Name;
        // One that is not in use has none loaded: what it is from is what there is.
        _line.Text = _model.Runs ? RuleSetText.Line(set) : set.Type == RuleSetType.Local ? L.Get("Local") : Uri.TryCreate(set.Source, UriKind.Absolute, out var from) ? from.Host : L.Get("Remote");
        _state.Text = _model.Runs ? RuleSetText.Updated(set, Clock.Now) : "";
        _state.Foreground = (RuleSetText.Failed(set) ? Theme.Danger : Theme.Caption).Brush;
        _update.Visibility = remote && !busy ? Visibility.Visible : Visibility.Collapsed;
        _busy.IsActive = busy;
        AutomationProperties.SetName(this, string.Join(L.Get("Comma"), new[] { set.Name, _line.Text, _state.Text }.Where(t => t.Length > 0)));
    }
}
