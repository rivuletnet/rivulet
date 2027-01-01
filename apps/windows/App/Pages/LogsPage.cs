using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>The kernel's log as sentences, or as it wrote it. It follows the newest line while it is scrolled to the end.</summary>
public sealed partial class LogsPage : Page
{
    private readonly LogsModel _model;
    private readonly Segments<bool> _views = new(L.Get("Show"), [(false, L.Get("Events")), (true, L.Get("Raw"))], false);
    private readonly SearchBox _search = new(L.Get("SearchLogs"), 200);
    private readonly Button _filter, _pause;
    private readonly TextBlock _filterLabel = Build.Text(L.Get("Filter"), 12.5), _pauseLabel = Build.Text(L.Get("Pause"), 12.5);
    private readonly FontIcon _pauseIcon = (FontIcon)Symbol.Pause.View(11, Theme.T2);
    private readonly Rows<LogRow> _rows;
    private readonly TextBlock _empty = Build.Text("", 13, Theme.Caption);
    private readonly Border _newest;
    private readonly LogNavigator _navigator;
    /// <summary>What was being read when the search or the filter began, and where; the list goes back there after it.</summary>
    private (bool Following, LogRow Row, double Top)? _before;

    public LogsPage(AppContext app) : base(app)
    {
        _model = new(app.Store);
        _rows = new(() => new LogCells(_model, Go), r => r.Key, selection: ListViewSelectionMode.Single, news: NewRows.Last);
        _rows.Turned += Newest;
        _rows.Selected += () => _rows.Follow(_rows.Following && _rows.Current is null);
        _rows.Clicked += row =>
        {
            _rows.Follow(false);
            _model.Turn(row);
            if (!row.Open) _rows.Reveal(row.Key);
        };
        _rows.View.RightTapped += (_, e) =>
        {
            if (_rows.ItemOf(e.OriginalSource) is { Event: not null } row) Menu(row).ShowAt(_rows.View, new FlyoutShowOptions { Position = e.GetPosition(_rows.View) });
        };
        _rows.View.ContextRequested += (_, e) =>
        {
            if (e.TryGetPosition(_rows.View, out Windows.Foundation.Point _) || _rows.ItemOf(e.OriginalSource) is not { Event: not null } row) return;
            e.Handled = true;
            Menu(row).ShowAt((FrameworkElement)e.OriginalSource);
        };
        _rows.View.KeyboardAccelerators.Add(Build.Key(Windows.System.VirtualKey.C, Windows.System.VirtualKeyModifiers.Control, () =>
        {
            if (_rows.Current is { Event: not null } row) Build.Copy(LogLines.Raw(row.Entries));
        }));
        _rows.View.KeyboardAcceleratorPlacementMode = KeyboardAcceleratorPlacementMode.Hidden;
        _rows.Loaded += (_, _) =>
        {
            // The list has no height to scroll by before it is laid out.
            DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, () => { if (_rows.Following && !_model.Paused) _rows.ToEnd(); });
        };

        _views.Picked += raw =>
        {
            var read = _rows.Following ? null : _rows.Reading;
            _model.Raw = raw;
            Fill();
            if (read is var (row, top)) Back(row, top);
            // A line that is the same in both is still drawn another way.
            _rows.Refresh();
        };
        _search.Changed += text => Narrow(() => _model.Search = text);
        _filter = Build.Quiet(Build.Row(6, Symbol.Filter.View(12, Theme.T2), _filterLabel), null, 9);
        _filter.Click += (_, _) => FilterMenu().ShowAt(_filter, new FlyoutShowOptions { Placement = FlyoutPlacementMode.BottomEdgeAlignedRight });
        _pause = Build.Quiet(Build.Row(6, _pauseIcon, _pauseLabel), Pause, 9);
        foreach (var button in new[] { _filter, _pause })
        {
            button.Margin = new(0);
            button.Height = 32;
        }
        var bar = Build.Row(2, _search, _filter, Build.Divider(), _pause);
        var head = Build.Columns("auto,*", 16, _views, bar.Align(HorizontalAlignment.Right));
        head.Padding = new(16, 0, 16, 0);

        var newest = Build.Quiet(Build.Row(6, Symbol.Down.View(11, Theme.T1), Build.Text(L.Get("Latest"), 12.5)), Follow, 12);
        newest.Margin = new(0);
        newest.Height = 32;
        _newest = new() { Style = Build.Style("Floating"), Child = newest, HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Bottom, Margin = new(0, 0, 0, 12), Visibility = Visibility.Collapsed };
        _navigator = new(Reveal);
        var body = Build.Rows("*,auto", 0, new Grid { Children = { _rows, _empty.Align(HorizontalAlignment.Center), _newest } }, _navigator);
        RowDefinitions.Add(new() { Height = new(50) });
        RowDefinitions.Add(new());
        Children.Add(head);
        Children.Add(Build.Sheet(body).At(row: 1));
    }

    protected override void Open(object? target)
    {
        if (target is string text) _search.Text = text;
        _model.Changed += Fill;
        _model.Open();
        Fill();
    }

    protected override void Close()
    {
        _model.Changed -= Fill;
        _model.Close();
    }

    public override void Find() => _search.Take();

    private void Fill()
    {
        _model.Reading = !_rows.Following;
        var rows = _model.Rows;
        _rows.Show(rows, still: _model.Paused);
        _navigator.Show(new(rows), _rows.Current?.Key);
        // Until the log is read there is nothing to count.
        _navigator.Opacity = _model.Loaded ? 1 : 0;
        _empty.Text = rows.Count > 0 || !_model.Loaded ? "" : _model.Narrowed ? L.Get("NoMatchingEntries") : L.Get("NoLogEntries");
        _filterLabel.Text = _model.Filter ?? L.Get("Filter");
        _filterLabel.Foreground = (_model.Filtered ? Theme.AccentText : Theme.T1).Brush;
        _pauseIcon.Glyph = (_model.Paused ? Symbol.Play : Symbol.Pause).Font;
        _pauseLabel.Text = !_model.Paused ? L.Get("Pause") : _model.Arrived == 0 ? L.Get("Continue") : L.F("Resume", (_model.Arrived > 999 ? "999" : _model.Arrived));
        // The count grows without pushing the search aside.
        _pauseLabel.MinWidth = _model.Paused ? 58 * Build.TextScale : 0;
        _pauseLabel.Foreground = (_model.Paused ? Theme.AccentText : Theme.T1).Brush;
        Newest();
    }

    private void Newest() => _newest.Visibility = _rows.Following || _model.Paused ? Visibility.Collapsed : Visibility.Visible;

    /// <summary>Changes what the search and the filter leave. Once they leave everything again, the list is where it was before them, or at the row chosen meanwhile.</summary>
    private void Narrow(Action change)
    {
        bool narrowed = _model.Narrowed;
        if (!narrowed) _before = _rows.Reading is var (row, top) ? (_rows.Following, row, top) : null;
        change();
        Fill();
        if (!narrowed || _model.Narrowed || _rows.Current is not null || _before is not { } before) return;
        if (before.Following && !_model.Paused) _rows.ToEnd(); else Back(before.Row, before.Top);
    }

    /// <summary>Puts a row where it was. The run of lines it stands for may begin with another one now.</summary>
    private void Back(LogRow row, double top)
    {
        var same = _model.Rows.FirstOrDefault(r => r.Key == row.Key) ?? _model.Rows.FirstOrDefault(r => row.Entries.Count > 0 && r.Entries.Any(e => e.Seq == row.Entries[0].Seq));
        if (same is null) return;
        _rows.Follow(false);
        _rows.Stand(same.Key, top);
    }

    private void Pause()
    {
        if (_model.Paused) Follow(); else _model.Paused = true;
    }

    private void Follow()
    {
        _rows.Select(null);
        _rows.Follow(true);
        _model.Paused = false;
        _rows.ToEnd();
        Newest();
    }

    /// <summary>Holds the list still at a row.</summary>
    private void Reveal(LogRow row)
    {
        _rows.Follow(false);
        _model.Paused = true;
        _rows.Select(row.Key);
        _rows.Center(row.Key);
        _navigator.Show(new(_model.Rows), row.Key);
    }

    private void Go(LogLink link)
    {
        if (link is LogLink.Outbound) App.Go(PageKind.Nodes, link.Name);
        else if (link is LogLink.RuleSet) App.Go(PageKind.Rules, RulesPage.SetTarget + link.Name);
    }

    private MenuFlyout Menu(LogRow row)
    {
        var menu = new MenuFlyout();
        menu.Items.Add(Build.Item(L.Get("Copy"), () => Build.Copy(_model.Raw || row.Event!.Raw ? LogLines.Raw(row.Entries) : $"{Format.Clock(row.Last!.TimeMs)} {row.Event.Text}"), Symbol.Copy));
        if (!_model.Raw) menu.Items.Add(Build.Item(L.Get("CopyRawText"), () => Build.Copy(LogLines.Raw(row.Entries))));
        menu.Items.Add(Build.Item(L.Get("CopyAll"), () => Build.Copy(LogLines.Raw(_model.Rows.SelectMany(r => r.Entries)))));
        if (!_model.Narrowed) return menu;
        menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(Build.Item(L.Get("ViewInFullLog"), () =>
        {
            _model.Paused = true;
            _model.Least = LogLevel.Trace;
            _model.Kinds.UnionWith(LogsModel.AllKinds);
            _search.Text = "";
            Fill();
            // The run the row stood for may have begun earlier once nothing is left out.
            if (_model.Rows.FirstOrDefault(r => r.Entries.Any(e => e.Seq == row.Entries[0].Seq)) is { } same) Reveal(same);
        }));
        return menu;
    }

    private MenuFlyout FilterMenu()
    {
        var menu = new MenuFlyout();
        foreach (var (text, least) in new[] { (L.Get("AllLevels"), LogLevel.Trace), (L.Get("ErrorsAndWarnings"), LogLevel.Warn), (L.Get("ErrorsOnly"), LogLevel.Error) })
        {
            var item = new RadioMenuFlyoutItem { Text = text, GroupName = "least", IsChecked = _model.Least == least };
            item.Click += (_, _) => Narrow(() => _model.Least = least);
            menu.Items.Add(item);
        }
        menu.Items.Add(new MenuFlyoutSeparator());
        foreach (var kind in LogsModel.AllKinds)
            menu.Items.Add(Build.Toggle(LogEvent.Title(kind), _model.Kinds.Contains(kind), on => Narrow(() => { if (on) _model.Kinds.Add(kind); else _model.Kinds.Remove(kind); })));
        if (_model.Kinds.Count != LogsModel.AllKinds.Count)
            menu.Items.Add(Build.Item(L.Get("AllCategories"), () => Narrow(() => _model.Kinds.UnionWith(LogsModel.AllKinds))));
        menu.Items.Add(new MenuFlyoutSeparator());
        var kept = new MenuFlyoutSubItem { Text = L.Get("RetainedByCore") };
        foreach (var level in LogLines.Levels)
        {
            var item = new RadioMenuFlyoutItem { Text = LogLines.Label(level), GroupName = "kept", IsChecked = _model.Kept == level };
            item.Click += (_, _) => _ = _model.Keep(level);
            kept.Items.Add(item);
        }
        menu.Items.Add(kept);
        return menu;
    }
}

/// <summary>A day's heading, or one event: when, of what kind, what happened, and its details when open.</summary>
public sealed partial class LogCells : Grid, IRow<LogRow>
{
    private readonly LogsModel _model;
    private readonly Action<LogLink> _go;
    private readonly Grid _day, _line;
    private readonly TextBlock _heading = Build.Text("", 12, Theme.Caption, Build.Semibold), _time = Build.Text("", 12, Theme.T3), _text = Build.Text("", 13), _times = Build.Text("", 12, Theme.Caption);
    private readonly Grid _mark = new() { Width = 16, Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent) };
    private readonly StackPanel _details = new() { Spacing = 4, Margin = new(112, 0, 20, 10), Visibility = Visibility.Collapsed };
    private (Symbol Sign, LogLevel Level)? _marked;
    private LogEvent? _said;

    public LogCells(LogsModel model, Action<LogLink> go)
    {
        (_model, _go) = (model, go);
        _day = Build.Columns("auto,*", 10, _heading, new Border { Height = 1, Background = Theme.Line.Brush });
        _day.Height = 34;
        _day.Padding = new(20, 6, 20, 0);
        _line = Build.Columns(FormattableString.Invariant($"{56 * Build.TextScale},16,auto,*"), 10, _time, _mark, _text, _times);
        // The sentence gives way to nothing but the count after it.
        _line.ColumnDefinitions[2].Width = new(1, GridUnitType.Auto);
        _line.Height = 28;
        _line.Padding = new(20, 0, 20, 0);
        _line.SizeChanged += (_, e) => _text.MaxWidth = Math.Max(0, e.NewSize.Width - 40 - 56 - 16 - 30 - 40);
        RowDefinitions.Add(new() { Height = GridLength.Auto });
        RowDefinitions.Add(new() { Height = GridLength.Auto });
        Children.Add(_day);
        Children.Add(_line);
        Children.Add(_details.At(row: 1));
    }

    private static Tint? Severity(LogLevel level) => level switch { LogLevel.Error => Theme.Danger, LogLevel.Warn => Theme.Reject, _ => null };

    public void Show(LogRow row)
    {
        bool day = row.Day is not null;
        _day.Visibility = day ? Visibility.Visible : Visibility.Collapsed;
        _line.Visibility = day ? Visibility.Collapsed : Visibility.Visible;
        _heading.Text = row.Day ?? "";
        _details.Visibility = row.Open ? Visibility.Visible : Visibility.Collapsed;
        if (row.Event is not { } said || row.Last is not { } last)
        {
            AutomationProperties.SetName(this, row.Day ?? "");
            return;
        }
        _time.Text = Format.Clock(last.TimeMs);
        var sign = Signs.Of(said);
        if (_marked != (sign, row.Level))
        {
            _marked = (sign, row.Level);
            _mark.Children.Clear();
            _mark.Children.Add(sign.View(sign.Beside(13), Severity(row.Level) ?? Theme.T3));
            _mark.Tip(LogEvent.Title(said.Kind));
        }
        if (_model.Raw) Write(row.Level, last.Message);
        else if (!ReferenceEquals(_said, said)) Say(said);
        _said = _model.Raw ? null : said;
        _times.Text = row.Entries.Count > 1 ? $"×{row.Entries.Count}" : "";
        if (row.Open) Detail(row, said);
        AutomationProperties.SetName(this, Words.Join(_time.Text, LogLines.Label(row.Level), _model.Raw ? last.Message : said.Text, _times.Text));
    }

    private static readonly FontFamily Code = (FontFamily)Application.Current.Resources["CodeFont"];

    private void Write(LogLevel level, string message)
    {
        _text.Inlines.Clear();
        _text.FontFamily = Code;
        _text.FontSize = 12;
        _text.Foreground = Theme.T1.Brush;
        _text.Inlines.Add(new Run { Text = level.Name().ToUpperInvariant().PadRight(6), Foreground = (Severity(level) ?? Theme.T3).Brush });
        _text.Inlines.Add(new Run { Text = message });
    }

    private void Say(LogEvent said)
    {
        _text.Inlines.Clear();
        _text.FontFamily = FontFamily.XamlAutoFontFamily;
        _text.FontSize = 13;
        _text.Foreground = (said.Raw ? Theme.Caption : Theme.T1).Brush;
        foreach (var part in said.Parts)
        {
            // Only what a page here can show is a link.
            if (part.Link is not (LogLink.Outbound or LogLink.RuleSet))
            {
                _text.Inlines.Add(new Run { Text = part.Text });
                continue;
            }
            var link = new Hyperlink { UnderlineStyle = UnderlineStyle.None, Foreground = Theme.AccentText.Brush, Inlines = { new Run { Text = part.Text } }, IsTabStop = false };
            link.Click += (_, _) => _go(part.Link);
            _text.Inlines.Add(link);
        }
    }

    private void Detail(LogRow row, LogEvent said)
    {
        _details.Children.Clear();
        void Add(string label, string value, bool code = false)
        {
            var figure = Build.Wrapping(value, 12.5);
            figure.IsTextSelectionEnabled = true;
            if (code) (figure.FontFamily, figure.FontSize) = (Code, 12);
            var name = Build.Text(label, 12.5, Theme.Caption);
            name.VerticalAlignment = VerticalAlignment.Top;
            _details.Children.Add(Build.Columns("84,*", 10, name, figure));
        }
        foreach (var (label, value) in said.Fields) Add(label, value);
        if (row.Entries.Count > 1) Add(L.Get("FirstSeen"), Format.Clock(row.Entries[0].TimeMs));
        if (!said.Raw) Add(L.Get("Raw"), row.Last!.Message, true);
    }
}

/// <summary>Under the log: how many errors and warnings it holds, and where they stand among the rest.</summary>
public sealed partial class LogNavigator : Grid
{
    private readonly Action<LogRow> _jump;
    private readonly (LogLevel Level, Button Button, FrameworkElement Icon, TextBlock Label, Tint Tint)[] _levels;
    private readonly Canvas _strip = new() { Height = 26, Background = Theme.T1.Fade(0).Brush };
    private readonly TextBlock _total = Build.Text("", 12, Theme.Caption);
    private readonly List<Rectangle> _bars = [];
    private IReadOnlyList<LogRow> _marks = [];
    private LogIndex _index = new([]);
    private string? _selected;

    public LogNavigator(Action<LogRow> jump)
    {
        _jump = jump;
        Height = 40;
        Padding = new(14, 0, 20, 0);
        BorderBrush = Theme.Line.Brush;
        BorderThickness = new(0, 1, 0, 0);
        _levels = [.. new[] { (LogLevel.Error, Symbol.ErrorFilled, Theme.Danger), (LogLevel.Warn, Symbol.WarningFilled, Theme.Reject) }.Select(l =>
        {
            var icon = l.Item2.View(13, l.Item3);
            var label = Build.Text("", 12);
            var button = Build.Quiet(Build.Row(6, icon, label), () => { if (_index.Previous(l.Item1, _selected) is { } row) _jump(row); });
            button.Margin = new(0);
            button.Height = 26;
            button.Tip(L.F("PreviousOccurrence", LogLines.Label(l.Item1)));
            return (l.Item1, button, icon, label, l.Item3);
        })];
        var row = Build.Columns("auto,auto,*,auto", 12, _levels[0].Button, _levels[1].Button, _strip, _total);
        row.VerticalAlignment = VerticalAlignment.Center;
        Children.Add(row);
        _strip.SizeChanged += (_, _) => Draw();
        _strip.PointerPressed += (_, e) =>
        {
            _strip.CapturePointer(e.Pointer);
            Jump(e);
        };
        _strip.PointerMoved += (_, e) =>
        {
            if (At(e) is { } under) ToolTipService.SetToolTip(_strip, Format.Clock(under.Last!.TimeMs));
            if (e.Pointer.IsInContact) Jump(e);
        };
        _strip.PointerReleased += (_, e) => _strip.ReleasePointerCapture(e.Pointer);
        _strip.Named(L.Get("NavigateInLogOrder"));
    }

    private LogRow? At(PointerRoutedEventArgs e) => _marks.Count == 0 || _strip.ActualWidth <= 0 ? null
        : _marks[Math.Clamp((int)(e.GetCurrentPoint(_strip).Position.X / _strip.ActualWidth * _marks.Count), 0, _marks.Count - 1)];

    private void Jump(PointerRoutedEventArgs e)
    {
        if (At(e) is { } row && row.Key != _selected) _jump(row);
    }

    public void Show(LogIndex index, string? selected)
    {
        (_index, _selected) = (index, selected);
        foreach (var (level, button, icon, label, tint) in _levels)
        {
            int count = index.Count(level);
            label.Text = $"{LogLines.Label(level)} {count}";
            label.Foreground = (count > 0 ? Theme.T1 : Theme.T3).Brush;
            Symbols.Paint(icon, count > 0 ? tint : Theme.T4);
            button.IsEnabled = count > 0;
        }
        _total.Text = L.Count("Entry", (ulong)index.Total, grouped: true);
        Draw();
    }

    private void Draw()
    {
        double width = _strip.ActualWidth;
        _marks = _index.Marks((int)(width / 6), _selected);
        while (_bars.Count < _marks.Count)
        {
            _bars.Add(new() { RadiusX = 1.5, RadiusY = 1.5, IsHitTestVisible = false });
            _strip.Children.Add(_bars[^1]);
        }
        for (int i = 0; i < _bars.Count; i++)
        {
            var bar = _bars[i];
            bar.Visibility = i < _marks.Count ? Visibility.Visible : Visibility.Collapsed;
            if (i >= _marks.Count) continue;
            var row = _marks[i];
            bool picked = row.Key == _selected;
            double step = width / _marks.Count;
            bar.Width = Math.Clamp(step - 2, 2, 8);
            bar.Height = picked ? 24 : row.Level switch { LogLevel.Error => 18, LogLevel.Warn => 13, _ => 6 };
            bar.Fill = (row.Level switch { LogLevel.Error => Theme.Danger, LogLevel.Warn => Theme.Reject, _ => picked ? Theme.Accent : Theme.T4.Fade(0.5) }).Brush;
            Canvas.SetLeft(bar, step * (i + 0.5) - bar.Width / 2);
            Canvas.SetTop(bar, (_strip.Height - bar.Height) / 2);
        }
    }
}
