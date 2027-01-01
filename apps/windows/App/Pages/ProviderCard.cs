using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>The subscription a configuration follows as a whole, or those one of the user's own takes its nodes from, each with its own update.</summary>
public sealed partial class ProviderCard : UserControl
{
    private readonly Action _update, _customize, _followAgain;
    private readonly Action<string> _updateSource, _correct;
    private readonly StackPanel _column = Build.Column(13);
    private readonly List<SourceRow> _rows = [];
    private Button? _other;
    private string? _drawn;

    /// <param name="update">Downloads what it follows now.</param>
    /// <param name="updateSource">Downloads one of the subscriptions of one of the user's own now.</param>
    /// <param name="correct">Opens the address of one.</param>
    public ProviderCard(Action update, Action customize, Action<string> updateSource, Action followAgain, Action<string> correct)
    {
        (_update, _customize, _updateSource, _followAgain, _correct) = (update, customize, updateSource, followAgain, correct);
        _column.Padding = new(ConfigOverview.Inset, 12, ConfigOverview.Inset, 13);
        Content = Build.Card(_column);
        Margin = new(24, 14, 20, 0);
    }

    /// <param name="ready">Whether what the configuration holds is known.</param>
    /// <param name="able">Whether it can be changed now.</param>
    public void Show(ConfigModel model, bool ready, bool able)
    {
        bool follows = model.Managed is not null;
        var lines = follows || ready ? model.Lines(Clock.Now) : [];
        Visibility = lines.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        if (lines.Count == 0) return;
        // A row that is replaced under the pointer loses its click.
        string drawn = $"{follows} {model.CanFollowAgain} {model.Shown}\n{string.Join('\n', follows ? [] : lines.Select(l => l.Name))}";
        if (drawn != _drawn)
        {
            _drawn = drawn;
            Lay(lines, follows, model.CanFollowAgain);
        }
        foreach (var (row, line) in _rows.Zip(lines))
        {
            bool updating = follows ? model.Checking : model.IsUpdating(line.Name);
            row.Show(line, updating, follows ? able : model.Store.Status.IsOpen, line.Address && model.Subject.Editable(line.Name));
        }
        if (_other is not null) _other.IsEnabled = able;
    }

    private void Lay(IReadOnlyList<SourceLine> lines, bool follows, bool again)
    {
        _rows.Clear();
        _column.Children.Clear();
        _other = follows || again ? new() { Content = Words.Text(TextTable.Message, follows ? "customize" : "follow_again") } : null;
        if (_other is not null) _other.Click += (_, _) => (follows ? _customize : _followAgain)();
        foreach (var line in lines)
        {
            if (_rows.Count > 0) _column.Children.Add(Line());
            var row = new SourceRow(_rows.Count == 0, follows ? _update : () => _updateSource(line.Name), () => _correct(line.Name), lines.Count == 1 ? _other : null);
            _rows.Add(row);
            _column.Children.Add(row);
        }
        if (_other is null || lines.Count == 1) return;
        _column.Children.Add(Line());
        _column.Children.Add(_other.Align(HorizontalAlignment.Right));
    }

    /// <summary>It starts where the words do.</summary>
    private static Border Line() => Build.Rule().Margin(ConfigOverview.Glyph + ConfigOverview.Gap, 0, 0, 0);
}

/// <summary>One subscription: its name, what is left of it and until when, a bar of that, and why its last update failed, all from one edge.</summary>
public sealed partial class SourceRow : Grid
{
    private const double Full = 240;
    private static readonly TimeSpan Slide = TimeSpan.FromMilliseconds(350), Fade = TimeSpan.FromMilliseconds(250);

    private readonly TextBlock _name = Build.Text("", 14, null, Build.Semibold).Whole(), _facts = Small(Theme.Caption), _failure = Small(Theme.T2);
    private readonly Border _left = new() { Height = 4, CornerRadius = new(2), HorizontalAlignment = HorizontalAlignment.Left }, _bar;
    private readonly Grid _failed;
    private readonly UpdateButton _update;
    private readonly Action _correct;
    private SourceLine? _line;
    private bool _correctable;

    private static TextBlock Small(Tint tint) => Build.Wrapping("", 12, tint);

    /// <param name="first">It has the card's cloud beside it.</param>
    /// <param name="other">What else can be done with it.</param>
    public SourceRow(bool first, Action update, Action correct, Button? other)
    {
        _correct = correct;
        ColumnSpacing = ConfigOverview.Gap;
        // The pointer finds its tip between the words too.
        Background = new Microsoft.UI.Xaml.Media.SolidColorBrush(Microsoft.UI.Colors.Transparent);
        foreach (var width in new GridLength[] { new(ConfigOverview.Glyph), new(1, GridUnitType.Star), GridLength.Auto }) ColumnDefinitions.Add(new() { Width = width });
        for (int i = 0; i < 4; i++) RowDefinitions.Add(new() { Height = GridLength.Auto });
        if (first) Children.Add(Signs.Subscription.View(Signs.Subscription.Beside(15), Theme.AccentText).Align(HorizontalAlignment.Center));
        (_name.TextWrapping, _name.MaxLines) = (TextWrapping.Wrap, 2);
        _facts.HorizontalAlignment = _failure.HorizontalAlignment = HorizontalAlignment.Left;
        _bar = new() { Width = Full, Height = 4, CornerRadius = new(2), Background = Theme.Rail.Brush, HorizontalAlignment = HorizontalAlignment.Left, Child = _left };
        _failed = Build.Columns("auto,*", 6, Symbol.WarningFilled.View(12, Theme.Reject), _failure);
        Children.Add(_name.At(0, 1));
        Children.Add(_facts.At(1, 1).Margin(0, 2, 0, 0));
        Children.Add(_bar.At(2, 1).Margin(0, 9, 0, 0));
        Children.Add(_failed.At(3, 1).Margin(0, 9, 0, 0));
        SetColumnSpan(_failed, 2);
        _update = new(update);
        var actions = Build.Row(8, other is null ? [_update] : [_update, other]);
        Children.Add(actions.At(0, 2).Align(HorizontalAlignment.Right));
        SetRowSpan(actions, 2);
    }

    /// <param name="correctable">The failure can be put right at its address.</param>
    public void Show(SourceLine line, bool updating, bool able, bool correctable)
    {
        _update.Show(updating, line.Failure is not null || line.Note is not null, able);
        // Words that are laid out again under the pointer lose their click.
        if (line == _line && correctable == _correctable) return;
        var was = _line;
        (_line, _correctable) = (line, correctable);
        _name.Text = line.Name;
        ToolTipService.SetToolTip(this, Words.Join(line.Total, line.More) is { Length: > 0 } tip ? tip : null);
        _facts.Inlines.Clear();
        if (line.Said is { } said) _facts.Inlines.Add(new Run { Text = said });
        if (line.Said is not null && line.Ends is not null) _facts.Inlines.Add(new Run { Text = " · " });
        if (line.Ends is { } ends)
        {
            var run = new Run { Text = ends };
            if (line.Near) run.Foreground = Theme.Warning.Brush;
            _facts.Inlines.Add(run);
        }
        if (line.Note is { } note)
        {
            if (_facts.Inlines.Count > 0) _facts.Inlines.Add(new LineBreak());
            _facts.Inlines.Add(new Run { Text = note });
        }
        _facts.Visibility = _facts.Inlines.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        _bar.Visibility = line.Left is null ? Visibility.Collapsed : Visibility.Visible;
        if (line.Left is { } left)
        {
            double to = left > 0 ? Math.Max(4, Full * left) : 0;
            if (was?.Left is not null) Build.Glide(_left, nameof(Width), _left.Width, to, Slide);
            _left.Width = to;
            _left.Background = (left < 0.1 ? Theme.Reject : Theme.Accent).Brush;
        }
        _failed.Visibility = line.Failure is null ? Visibility.Collapsed : Visibility.Visible;
        if (line.Failure is not { } failure) return;
        if (was is { Failure: null }) Build.Glide(_failed, nameof(Opacity), 0, 1, Fade);
        ToolTipService.SetToolTip(_failure, line.Why);
        _failure.Inlines.Clear();
        _failure.Inlines.Add(new Run { Text = failure });
        if (!correctable) return;
        var link = new Hyperlink { UnderlineStyle = UnderlineStyle.None, Foreground = Theme.AccentText.Brush, Inlines = { new Run { Text = L.Get("EditURL") } } };
        link.Click += (_, _) => _correct();
        _failure.Inlines.Add(new Run { Text = "   " });
        _failure.Inlines.Add(link);
    }
}

/// <summary>更新: busy while it does, and then a check for a moment, as nothing else may have changed.</summary>
public sealed partial class UpdateButton : Button
{
    private static readonly TimeSpan Said = TimeSpan.FromSeconds(1.6);
    private readonly TextBlock _word = new() { Text = L.Get("UpdateAction") };
    private readonly ProgressRing _busy = new() { Width = 16, Height = 16, MinWidth = 0, MinHeight = 0, IsActive = false };
    private readonly FrameworkElement _check = Symbol.Check.View(14, Theme.Ok);
    private bool _updating;
    private int _done;

    public UpdateButton(Action update)
    {
        _check.Opacity = 0;
        // All in one place: it stays as wide as its word.
        Content = new Grid { Children = { _word, _busy.Align(HorizontalAlignment.Center), _check.Align(HorizontalAlignment.Center) } };
        Click += (_, _) => update();
        Say(false);
    }

    public void Show(bool updating, bool failed, bool able)
    {
        IsEnabled = able && !updating;
        if (updating == _updating) return;
        _updating = _busy.IsActive = updating;
        _done++;
        Say(!updating && !failed);
    }

    private async void Say(bool done)
    {
        int now = _done;
        _word.Opacity = _updating || done ? 0 : 1;
        _check.Opacity = done ? 1 : 0;
        this.Named(_updating ? L.Get("Updating") : done ? L.Get("Updated") : L.Get("UpdateAction"));
        if (!done) return;
        await Task.Delay(Said);
        if (now == _done) Say(false);
    }
}

/// <summary>
/// Every configuration there is, once there is more than one: which is in use, and whether it
/// follows a subscription or a device or is the user's own.
/// </summary>
public sealed partial class ProfileStrip : UserControl
{
    private readonly ConfigModel _model;
    private readonly Action<string> _pick;
    private readonly Func<string, MenuFlyout> _menu;
    private readonly StackPanel _row = Build.Row(8);
    private readonly ScrollViewer _scroll;
    private string? _shown, _drawn;

    /// <param name="menu">What can be done with one of them, by its name.</param>
    public ProfileStrip(ConfigModel model, Action<string> pick, Func<string, MenuFlyout> menu)
    {
        (_model, _pick, _menu) = (model, pick, menu);
        _row.Padding = new(24, 14, 20, 2);
        Content = _scroll = new()
        {
            Content = _row, HorizontalScrollMode = ScrollMode.Auto, HorizontalScrollBarVisibility = ScrollBarVisibility.Auto, VerticalScrollMode = ScrollMode.Disabled,
            VerticalScrollBarVisibility = ScrollBarVisibility.Disabled,
        };
    }

    public void Show(bool enabled)
    {
        Visibility = _model.Profiles.Count > 1 ? Visibility.Visible : Visibility.Collapsed;
        // The kernel reports something every moment; a tile that is replaced under the pointer loses its click.
        string drawn = string.Join('\n', _model.Profiles.Select(p => $"{p.Name}\t{Signs.Of(p)}\t{Detail(p)}\t{p.Current}\t{p.Name == _model.Shown}")) + enabled + _model.Store.State;
        if (drawn == _drawn) return;
        _drawn = drawn;
        // A control that left the window has no focus any more, so its state is asked first.
        var (at, focus) = _row.Children.OfType<Button>().Select((b, i) => (i, b.FocusState)).FirstOrDefault(x => x.FocusState != FocusState.Unfocused);
        _row.Children.Clear();
        if (_model.Profiles.Count <= 1) return;
        foreach (var p in _model.Profiles) _row.Children.Add(Tile(p, enabled));
        if (focus != FocusState.Unfocused && _row.Children.ElementAtOrDefault(at) is Button again) again.Focus(focus);
        if (_shown == _model.Shown) return;
        _shown = _model.Shown;
        if (_model.Profiles.Index().FirstOrDefault(x => x.Item.Name == _shown) is { Item: not null, Index: var shown })
            DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, () => (_row.Children.ElementAtOrDefault(shown) as FrameworkElement)?.StartBringIntoView(new() { TargetRect = new(-24, 0, 208 + 44, 52) }));
    }

    private string Detail(ProfileInfo p) => Words.Join(
        p.Follows is { } follows ? DeviceLinks.Source(follows, p.Name) : Words.Text(TextTable.Message, p.Source is not null ? "profile_provider" : "profile_own"),
        DeviceLinks.Changed(p, _model.Store.Follow) is { } at ? Format.Ago(at, Clock.Now) : null);

    private Button Tile(ProfileInfo p, bool enabled)
    {
        bool on = p.Name == _model.Shown;
        var words = Build.Column(1, Build.Text(p.Name, 13, null, on ? Build.Semibold : Build.Medium).Whole(), Build.Text(Detail(p), 11.5, Theme.Caption).Whole());
        words.VerticalAlignment = VerticalAlignment.Center;
        var row = Build.Columns("20,*,auto", 10, Signs.Of(p).View(15, on ? Theme.AccentText : Theme.T3), words, p.Current ? Symbol.Done.View(15, _model.Store.State == RunState.Running ? Theme.Ok : Theme.T3) : new Border());
        row.Padding = new(12, 0, 12, 1);
        var button = Build.Quiet(Build.Card(row, on ? "ChosenTile" : "Tile"), () => _pick(p.Name), 0);
        button.VerticalContentAlignment = VerticalAlignment.Stretch;
        (button.Width, button.Height, button.IsEnabled) = (208, 52 * Math.Max(1, Build.TextScale), enabled);
        AutomationProperties.SetItemStatus(button, on ? L.Get("Showing") : "");
        button.Menu(() => _menu(p.Name));
        return button.Named(string.Join(L.Get("Comma"), new[] { p.Name, Detail(p), p.Current ? _model.Store.State == RunState.Running ? L.Get("InUse") : L.Get("Current") : "" }.Where(t => t.Length > 0)));
    }
}
