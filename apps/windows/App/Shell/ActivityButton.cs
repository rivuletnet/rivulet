using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Rivulet.App;

/// <summary>Only the notices that have landed are counted here.</summary>
public sealed partial class ActivityButton : Button
{
    private (Symbol, Tint)[] _marks = [];
    private int _count = -1;
    private bool _open;

    public ActivityButton()
    {
        Style = Build.Style("QuietButton");
        MinWidth = Height = 34;
        CornerRadius = new(17);
        HorizontalContentAlignment = HorizontalAlignment.Center;
        Padding = new(0);
    }

    public void Show(IReadOnlyList<ActivityItem> items, bool open)
    {
        string title = open ? L.Get("HomeNoticeClose") : items.Count == 0 ? L.Get("HomeNoticeActivity") : L.Count("HomeNoticeCount", items.Count);
        this.Tip(open || items.Count == 0 ? title : string.Join("\n", items.Take(8).Select(i => i.Text))).Named(title);
        var marks = items.Select(NoticeCard.Mark).Distinct().Take(Build.TextScale > 1.3 || XamlRoot?.Size.Width < 970 ? 1 : 4).ToArray();
        if (_open == open && _count == items.Count && _marks.SequenceEqual(marks)) return;
        if (open || items.Count == 0) Content = (open ? Symbol.Close : Symbol.History).View(16, Theme.T2);
        else
        {
            var row = Build.Row(4);
            foreach (var (sign, color) in marks) row.Children.Add(sign.View(12, color));
            row.Children.Add(Build.Text(items.Count.ToString(L.Current), 12, null, Build.Semibold));
            var fill = marks[0].Item2;
            Content = new Border
            {
                Padding = new(9, 3, 9, 3), CornerRadius = new(16), BorderThickness = new(1), Child = row,
                Background = fill.Fade(0.14, 0.2).Brush, BorderBrush = fill.Fade(0.42).Brush,
            };
        }
        if (_count >= 0) Motion.Pop((FrameworkElement)Content, !open && items.Count > _count ? 1.14 : 0.65);
        (_count, _marks, _open) = (items.Count, marks, open);
    }
}

/// <summary>The clock opens the last hour. Current notices have their own list above the page.</summary>
public sealed partial class ActivityPanel : Flyout
{
    private readonly AppContext _app;
    private readonly ActivityModel _model;
    private readonly StackPanel _list = new() { Padding = new(18, 0, 18, 6) };
    private readonly Ticker _again;
    private IReadOnlyList<ActivityEvent>? _shown;
    private bool _loaded;

    public ActivityPanel(AppContext app)
    {
        (_app, _model) = (app, app.Activity);
        Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.Bottom;
        this.Grounded();
        Content = Build.Rows("auto,*", 0, Build.Text(L.Get("LastHour"), 13.5, null, Build.Semibold).Margin(18, 14, 18, 6),
            new ScrollViewer { Content = _list, MaxHeight = 394 }).Sized(386);
        _again = new(TimeSpan.FromSeconds(15), _model.Load);
        Opened += (_, _) =>
        {
            _model.Changed += Fill;
            _again.Start();
            _model.Load();
            Fill();
        };
        Closed += (_, _) =>
        {
            _again.Stop();
            _model.Changed -= Fill;
        };
        Fill();
    }

    private void Fill()
    {
        var recent = _model.Now.Recent;
        if (_loaded == _model.Loaded && _shown is not null && _shown.SequenceEqual(recent)) return;
        (_shown, _loaded) = (recent, _model.Loaded);
        _list.Children.Clear();
        foreach (var e in recent) Happened(e);
        if (recent.Count == 0) Empty(Symbol.Clock, _loaded ? L.Get("NoEventsInTheLastHour") : L.Get("Loading"));
    }

    private void Line()
    {
        if (_list.Children.Count > 0 && _list.Children[^1] is not TextBlock) _list.Children.Add(Build.Rule());
    }

    private void Empty(Symbol symbol, string text)
    {
        var column = Build.Column(10, symbol.View(20, Theme.T3), Build.Text(text, 13, Theme.Caption));
        column.HorizontalAlignment = HorizontalAlignment.Center;
        column.Margin = new(0, 34, 0, 40);
        _list.Children.Add(column);
    }

    private void Happened(ActivityEvent e)
    {
        Line();
        var words = Build.Column(3, Build.Wrapping(e.Text));
        if (e.Detail is { Length: > 0 } detail) words.Children.Add(Build.Wrapping(detail, 12, Theme.Caption));
        if (e.EndedMs is { } over && over >= e.AtMs) words.Children.Add(Build.Text(L.Get("Duration") + (over - e.AtMs < Traffic.MinuteMs ? L.Get("UnderMin") : Format.Duration(over - e.AtMs)), 12, Theme.Caption));
        var time = Build.Text(Format.HourMinute(e.EndedMs ?? e.AtMs), 12, Theme.Caption);
        FrameworkElement end = Build.Text(e.Ending ?? "", 12, Theme.Caption);
        if (e.Undoable)
        {
            var undo = new Button { Content = L.Get("Undo"), FontSize = 12.5, Padding = new(12, 4, 12, 5), MinHeight = 0 };
            undo.Click += async (_, _) =>
            {
                undo.IsEnabled = false;
                await _model.TakeBack(e);
                undo.IsEnabled = true;
            };
            end = undo;
        }
        time.VerticalAlignment = VerticalAlignment.Top;
        time.Margin = new(0, 1, 0, 0);
        var look = Build.Quiet(Build.Columns("auto,*", 12, time, words), () =>
        {
            Hide();
            Lead(e.Place);
        }, 8);
        look.HorizontalAlignment = HorizontalAlignment.Stretch;
        look.HorizontalContentAlignment = HorizontalAlignment.Stretch;
        look.Padding = new(8, 9, 8, 9);
        _list.Children.Add(Build.Columns("*,auto", 12, look.Named(Words.Join(e.Text, e.Detail)), end));
    }

    private void Lead(ActivityPlace place)
    {
        if (place is ActivityPlace.About { Aim.Change: { } change }) _app.ShowChange(change);
        else
        {
            var (page, target) = place is ActivityPlace.At at ? (at.Page, at.Target) : Pages.For(((ActivityPlace.About)place).Aim, name => _app.Endpoints.All.FirstOrDefault(e => e.Name == name)?.Type);
            _app.Go(page, target);
        }
    }
}
