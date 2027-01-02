using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Windows.System;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>The connections in a table. Under it the one that is chosen, or else what the table is narrowed to.</summary>
public sealed partial class ConnectionsView : Grid
{
    private readonly KernelStore _store;
    private readonly AppContext _app;
    private readonly InsightModel _insight;
    private readonly ConnectionsModel _model;
    private readonly TableHead<FlowColumn> _head;
    private readonly Table<FlowRow, FlowColumn> _table;
    private readonly FlowInspector _inspector;
    private readonly SubjectPanel _subject;
    private readonly ConnectionsFoot _foot;
    private readonly Part _empty = new();
    private string? _selected;
    private bool _over;
    /// <summary>What the details were closed of; they open again with something else.</summary>
    private LinkKey? _dismissed;
    private int _choices;
    private (string Filters, FlowScopeView View, string Search, bool Everywhere, FlowEvidence? Evidence) _narrowed;
    private (FlowColumn, bool) _order;

    public ConnectionsView(AppContext app, InsightModel model)
    {
        (_app, _store, _insight, _model) = (app, app.Store, model, model.Connections);
        var layout = new TableLayout<FlowColumn>(
            new(FlowColumn.State, "", 12, Sorts: false),
            new(FlowColumn.Icon, "", 17, Sorts: false),
            new(FlowColumn.Source, Words.Kind(ConclusionObjectKind.App), 96, Rank: 3, Share: 0.6),
            new(FlowColumn.Target, L.Get("Destination"), 128, Share: 2),
            new(FlowColumn.Protocol, L.Get("Protocol"), L.Language == "zh" ? 42 : 70, Rank: 4),
            new(FlowColumn.Rule, L.Get("MatchedRule"), 84, Rank: 5, Share: 0.5),
            new(FlowColumn.Exit, L.Get("Outbound"), 88, Rank: 1, Share: 0.5),
            new(FlowColumn.Reason, L.Get("Reason"), 130, Share: 0.7),
            new(FlowColumn.DownRate, "↓ " + Words.Download, 74, Right: true),
            new(FlowColumn.UpRate, "↑ " + Words.Upload, 74, Right: true),
            new(FlowColumn.Bytes, L.Get("Total"), 66, Rank: 6, Right: true),
            new(FlowColumn.FirstByte, L.Get("FirstByte"), L.Language == "ru" ? 90 : 68, Rank: 2, Right: true),
            new(FlowColumn.Length, L.Get("Time"), 76, Rank: 7, Right: true),
            new(FlowColumn.Started, L.Get("StartTime"), 58, Rank: 1, Right: true));
        _head = new(layout, _model.Order, c => c is FlowColumn.Source or FlowColumn.Target or FlowColumn.Protocol or FlowColumn.Rule or FlowColumn.Exit or FlowColumn.Reason);
        _head.Sorted += _model.Sort;
        _table = new(layout, _head, () => new FlowCells(layout, () => _model.At, _model.ProgramOf, r => _model.Troubles.Of(r) is not null), r => r.Key, ListViewSelectionMode.Extended, NewRows.First);
        _table.Body.Selected += () =>
        {
            if (Reads) _table.Body.Follow(false); else _table.Body.Settle();
            Inspect(_table.Body.Chosen is [var one] ? one.Key : null);
        };
        _table.Body.Turned += Hold;
        _table.Body.View.RightTapped += (_, e) =>
        {
            if (_table.Body.ItemOf(e.OriginalSource) is not { } row) return;
            var chosen = _table.Body.Chosen;
            Menu(chosen.Any(r => r.Key == row.Key) ? chosen : [row]).ShowAt(_table.Body.View, new FlyoutShowOptions { Position = e.GetPosition(_table.Body.View) });
        };
        _table.Body.View.ContextRequested += (_, e) =>
        {
            if (e.TryGetPosition(_table.Body.View, out Windows.Foundation.Point _) || _table.Body.Chosen is not { Count: > 0 } chosen) return;
            e.Handled = true;
            Menu(chosen).ShowAt((FrameworkElement)e.OriginalSource);
        };
        _table.Body.View.KeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Escape && _selected is not null) Inspect(null);
            else if (e.Key == VirtualKey.Delete && _table.Body.Chosen.Any(r => r.Active)) _ = _model.End(_table.Body.Chosen);
            else return;
            e.Handled = true;
        };
        _table.Body.PointerEntered += (_, _) => Over(true);
        _table.Body.PointerExited += (_, _) => Over(false);
        _inspector = new(app, model, () => Inspect(null)) { Visibility = Visibility.Collapsed };
        _subject = new(app, model, () =>
        {
            _dismissed = _model.Subject?.Key;
            Fill();
        }) { Visibility = Visibility.Collapsed };
        _foot = new(app, _model);
        Children.Add(Build.Rows("*,auto,auto,auto", 0, new Grid { Children = { _table, _empty.Align(HorizontalAlignment.Center) } }, _inspector, _subject, _foot));
    }

    private void Over(bool over)
    {
        _over = over;
        Hold();
    }

    private bool Reads => _table.Body.Chosen.Count > 0;

    private void Hold() => _model.Held = _over || Reads || !_table.Body.Following;

    public void Fill()
    {
        // Closed with the window, the model forgot that a row is being read.
        Hold();
        var listing = _model.Listing;
        // What failed, was refused or is over moves nothing: its reason takes the place of the rates.
        FlowColumn[] still = _model.View is FlowScopeView.Failed or FlowScopeView.Refused || _model.Evidence is not null ? [FlowColumn.DownRate, FlowColumn.UpRate] : [FlowColumn.Reason];
        _table.Hide(_model.Chosen(FlowAxis.Source) is null ? still : [.. still, FlowColumn.Icon, FlowColumn.Source]);
        _table.Body.Show(listing.Rows, still: _over);
        _table.Body.Refresh();
        string? none = listing.Rows.Count > 0 || !_model.Loaded && _model.Evidence is null ? null : _model.IsNarrowed ? L.Get("NoMatchingConnections") : L.Get("NoConnections");
        string? host = none is null ? null : Flows.Host(_model.Search);
        var (testing, tested) = host is null ? default : (_model.Test.Testing == host, _model.Test.Of(host));
        _empty.Show((none, host, testing, tested), () => none is null ? null : Nothing(none, host, testing, tested));
        _foot.Fill(listing);
        if (_choices != _model.Choices)
        {
            (_choices, _dismissed) = (_model.Choices, null);
            if (_selected is not null) Inspect(null, false);
        }
        // One that ended while it is read stays; one that something else is listed instead of goes.
        var narrowed = (string.Join('\n', _model.Filters.Select(f => f.Key)), _model.View, _model.Search, _model.Everywhere, _model.Evidence);
        bool turned = narrowed != _narrowed;
        var order = (_head.Order, _head.Ascending);
        _narrowed = narrowed;
        // Another list, or another order of it, begins at its first row.
        if (turned || order != _order) _table.Body.ToStart();
        _order = order;
        var row = _selected is null || turned && listing.Rows.All(r => r.Key != _selected) ? null : _model.Find(_selected);
        if (row is null && _selected is not null) Inspect(null, false);
        _inspector.Visibility = row is null ? Visibility.Collapsed : Visibility.Visible;
        if (row is not null) _inspector.Show(row);
        var subject = _model.Subject;
        if (subject?.Key != _dismissed) _dismissed = null;
        bool details = row is null && subject is not null && _dismissed is null;
        _subject.Visibility = details ? Visibility.Visible : Visibility.Collapsed;
        if (details) _subject.Show(subject!, listing);
    }

    /// <summary>An empty list, and a test of what was searched for in it.</summary>
    private StackPanel Nothing(string text, string? host, bool testing, SiteTest? tested)
    {
        var column = Build.Column(8, Build.Text(text, 13, Theme.Caption).Align(HorizontalAlignment.Center));
        if (host is null) return column;
        var link = Build.Link(L.Get("TestPrefix") + host, () => _ = _model.Test.Run(host, host)).Align(HorizontalAlignment.Center);
        link.IsEnabled = !testing;
        column.Children.Add(link);
        if (testing) column.Children.Add(Build.Spinner(16).Align(HorizontalAlignment.Center));
        if (tested is not null) column.Children.Add(NodeActions.Result(_store, tested, HorizontalAlignment.Center));
        return column;
    }

    private void Inspect(string? key, bool fill = true)
    {
        if (key is null && _selected is not null)
        {
            _table.Body.Select(null);
            _table.Body.Settle();
        }
        _selected = key;
        Hold();
        if (fill) Fill();
    }

    private MenuFlyout Menu(IReadOnlyList<FlowRow> rows)
    {
        var menu = new MenuFlyout();
        int live = rows.Count(r => r.Active);
        if (rows is [var one])
        {
            menu.Items.Add(Build.Item(L.Get("CopyDestination"), () => Build.Copy(one.Target), Symbol.Copy));
            foreach (var (axis, text) in new[] { (FlowAxis.Source, L.Get("OnlyThisApp")), (FlowAxis.Site, L.Get("OnlyThisSite")), (FlowAxis.Exit, L.Get("OnlyThisOutbound")) })
            {
                var point = one.Of(axis);
                if (_model.IsChosen(point.Key)) continue;
                menu.Items.Add(Build.Item(text, () =>
                {
                    _model.Axis = axis;
                    _model.Toggle(point);
                }, axis == FlowAxis.Source ? Symbol.Filter : null));
            }
            if (RerouteMenu.Of(this, _app, one.Of(FlowAxis.Site), one) is { } ways) menu.Items.Add(ways);
            // The result stands in the connection's details.
            if (one.TestTarget is { } target)
                menu.Items.Add(Build.Item(L.Get("TestAction"), () =>
                {
                    _table.Body.Select(one.Key);
                    Inspect(one.Key);
                    _ = _model.Test.Run(one.Key, target);
                }, Symbol.Speed));
        }
        else menu.Items.Add(Build.Item(L.Get("CopyDestination"), () => Build.Copy(string.Join("\r\n", rows.Select(r => r.Target).Distinct())), Symbol.Copy));
        menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(Build.Item(live > 1 ? L.Count("DisconnectConnection", live) : L.Get("DisconnectAction"), () => _ = _model.End(rows), Symbol.Close, live > 0));
        return menu;
    }
}

/// <summary>Under the table: whether it goes on, what moves now, and which network and period it is of.</summary>
public sealed partial class ConnectionsFoot : Grid
{
    private readonly AppContext _app;
    private readonly ConnectionsModel _model;
    private readonly TextBlock _active = Build.Text("", 12.5), _down = Build.Text("", 12.5), _up = Build.Text("", 12.5), _partial = Build.Text(L.Get("PartialHistory"), 12.5, Theme.Warning),
        _place = Build.Text("", 12.5), _period = Build.Text("", 12.5);
    private readonly Button _pause, _network, _minutes;
    private readonly StackPanel _live;

    public ConnectionsFoot(AppContext app, ConnectionsModel model)
    {
        (_app, _model) = (app, model);
        Height = 38;
        Padding = new(8, 0, 8, 0);
        BorderBrush = Theme.Line.Brush;
        BorderThickness = new(0, 1, 0, 0);
        _pause = Build.IconButton(Symbol.Pause, L.Get("Pause"), () => model.Paused = !model.Paused, 13, 28);
        var dot = new Border { Width = 7, Height = 7, CornerRadius = new(3.5), Background = Theme.Ok.Brush, VerticalAlignment = VerticalAlignment.Center };
        _live = Build.Row(16, _pause, Build.Row(7, dot, _active), Build.Row(5, Symbol.Down.View(11, Theme.Down), _down), Build.Row(5, Symbol.Up.View(11, Theme.Up), _up));
        _place.MaxWidth = 130;
        _network = Build.MenuButton(_place, () => new()
        {
            Items = { Build.Radio(Current ?? "", !model.Everywhere, () => model.Everywhere = false), Build.Radio(L.Get("AllNetworks"), model.Everywhere, () => model.Everywhere = true) },
        }, 28);
        _minutes = Build.MenuButton(_period, () =>
        {
            var menu = new MenuFlyout();
            foreach (int minutes in ConnectionsModel.Periods) menu.Items.Add(Build.Radio(Near(minutes), minutes == model.Minutes, () => model.Minutes = minutes));
            return menu;
        }, 28);
        Children.Add(Build.Columns("auto,*,auto,auto", 4, _live, _partial.Margin(12, 0, 0, 0), _network, _minutes));
    }

    private static string Near(int minutes) => L.F("LastMin", minutes);
    private string? Current => _app.Store.Info?.Network?.Id is { } id ? _app.Store.NetworkName(id) ?? Words.Word("scope.local_network") : null;

    public void Fill(FlowListing listing)
    {
        bool live = _model.Evidence is null;
        _live.Visibility = _minutes.Visibility = live ? Visibility.Visible : Visibility.Collapsed;
        // Until they are read there is nothing to count.
        (_live.Opacity, _live.IsHitTestVisible) = (_model.Loaded ? 1 : 0, _model.Loaded);
        _network.Visibility = live && Current is not null ? Visibility.Visible : Visibility.Collapsed;
        _partial.Visibility = _model.Partial ? Visibility.Visible : Visibility.Collapsed;
        Visibility = live || _model.Partial ? Visibility.Visible : Visibility.Collapsed;
        _place.Text = _model.Everywhere ? L.Get("AllNetworks") : Current ?? "";
        _period.Text = Near(_model.Minutes);
        _active.Text = L.F("Active", listing.Count(FlowScopeView.Active));
        Build.Figure(_down, Format.Rate(listing.Down), 11);
        Build.Figure(_up, Format.Rate(listing.Up), 11);
        ((FontIcon)_pause.Content).Glyph = (_model.Paused ? Symbol.Play : Symbol.Pause).Font;
        _pause.Tip(_model.Paused ? L.Get("Continue") : L.Get("Pause"));
    }
}

/// <summary>A connection's cells.</summary>
public sealed partial class FlowCells : Grid, IRow<FlowRow>
{
    private readonly TableLayout<FlowColumn> _layout;
    private readonly FontIcon _state = new() { FontSize = 11, IsTextScaleFactorEnabled = false };
    private readonly TextBlock _source = Build.Text().Whole(), _target = Build.Text().Whole(), _rule = Build.Text("", 13, Theme.T2).Whole(), _exit = Build.Text().Whole(), _reason = Build.Text("", 12.5, Theme.T2).Whole(),
        _times = Build.Text("", 12, Theme.Caption), _up = Build.Text("", 12.5), _down = Build.Text("", 12.5), _bytes = Build.Text("", 12.5), _first = Build.Text("", 12.5), _length = Build.Text("", 12.5, Theme.T2), _started = Build.Text("", 12.5, Theme.T2);
    private readonly Func<ulong> _now;
    private readonly Func<FlowRow, string?> _program;
    private readonly Func<FlowRow, bool> _alarms;
    private readonly AppIcon _icon = new(16);
    private readonly ProtocolTag _protocol = new();
    private int _version = -1;

    /// <param name="now">The time the list is of.</param>
    /// <param name="program">The program that made a connection, for its icon.</param>
    /// <param name="alarms">Whether one failed in a listed problem.</param>
    public FlowCells(TableLayout<FlowColumn> layout, Func<ulong> now, Func<FlowRow, string?> program, Func<FlowRow, bool> alarms)
    {
        (_layout, _now, _program, _alarms) = (layout, now, program, alarms);
        Height = 30;
        foreach (var cell in new FrameworkElement[] { _state, _icon, _source, Build.Columns("*,auto", 6, _target, _times), _protocol, _rule, _exit, _reason, _down, _up, _bytes, _first, _length, _started }) Children.Add(cell);
    }

    private static (string Glyph, Tint Tint) State(FlowOutcome outcome, bool alarm) => outcome switch
    {
        FlowOutcome.Active => ("\uE91F", Theme.Ok), FlowOutcome.Done => ("\uE73E", Theme.T4), FlowOutcome.Refused => (Symbols.Blocked, Theme.Reject), FlowOutcome.FellBack => ("\uE7A7", Theme.T4), _ => ("\uE783", alarm ? Theme.Danger : Theme.T3),
    };

    public void Show(FlowRow row)
    {
        if (_version != _layout.Version)
        {
            _version = _layout.Version;
            _layout.Apply(this);
        }
        bool alarm = _alarms(row);
        (string glyph, var tint) = State(row.Outcome, alarm);
        _state.Glyph = glyph;
        _state.FontSize = row.Active ? 8 : 11;
        _state.Foreground = tint.Brush;
        _state.Tip(row.Ending ?? L.Get("ActiveFilter"));
        var f = row.Flow;
        bool refused = row.TurnedAway;
        _started.Text = f.StartedMs > 0 ? Format.Clock(f.StartedMs) : "—";
        _icon.Show(f.Origin?.Kind, _program(row));
        _source.Text = row.Source;
        _target.Text = row.Target;
        // Beside the target, which is cut short where there is no room for both.
        _times.Text = row.Times ?? "";
        _times.Visibility = row.Times is null ? Visibility.Collapsed : Visibility.Visible;
        _protocol.Show(row.Protocol);
        _rule.Text = row.Rule;
        _exit.Text = row.Exit;
        _exit.Foreground = (row.Outcome == FlowOutcome.Refused ? Theme.T3 : Theme.T1).Brush;
        _reason.Text = row.Ending ?? "";
        Speed(_down, row, f.DownloadRate, Theme.DownText);
        Speed(_up, row, f.UploadRate, Theme.UpText);
        Figure(_bytes, refused ? null : Format.Bytes(row.Bytes), row.Bytes == 0);
        bool failed = row.Outcome == FlowOutcome.Failed && f.Timing?.FirstDownloadMs is null;
        if (failed) (_first.Text, _first.Foreground) = (L.Get("Failed"), (alarm ? Theme.Danger : Theme.T2).Brush);
        else if (row.Outcome == FlowOutcome.FellBack) (_first.Text, _first.Foreground) = (Flows.FellBack, Theme.Caption.Brush);
        else Figure(_first, f.Timing?.FirstDownloadMs is { } ms ? Format.Ms(ms) : null, false);
        _length.Text = row.Length(_now()) is { } length ? Flows.Duration(length) : "—";
        AutomationProperties.SetName(this, string.Join(L.Get("Comma"), row.Source, $"{row.Target} {row.Times}".TrimEnd(), row.Exit, row.Ending ?? L.Get("ActiveFilter"), $"{Words.Download} {Format.Bytes(f.DownloadedBytes)}"));
    }

    /// <summary>What it moves now. One that ended moves nothing, and nothing is said.</summary>
    private static void Speed(TextBlock block, FlowRow row, ulong rate, Tint tint)
    {
        block.Text = !row.Active ? "" : rate == 0 ? "0" : Format.Rate(rate);
        block.Foreground = (rate == 0 ? Theme.T4 : tint).Brush;
        block.FontWeight = rate >= 1_000_000 ? Build.Semibold : Microsoft.UI.Text.FontWeights.Normal;
    }

    private static void Figure(TextBlock block, string? text, bool none)
    {
        block.Text = text ?? "—";
        block.Foreground = (text is null || none ? Theme.T4 : Theme.T1).Brush;
    }
}

/// <summary>What a connection speaks, or what carries it.</summary>
public sealed partial class ProtocolTag : Grid
{
    private readonly TextBlock _text = Build.Text("", 10, null, Build.Semibold);
    private readonly Border _plate = new() { CornerRadius = new(4), Height = 17, HorizontalAlignment = HorizontalAlignment.Left, Padding = new(5, 0, 5, 0) };

    public ProtocolTag()
    {
        VerticalAlignment = VerticalAlignment.Center;
        _plate.Child = _text;
        Children.Add(_plate);
    }

    public void Show(string label)
    {
        var tint = label switch { "TLS" => Theme.UpText, "TCP" or "HTTP" => Theme.DownText, "QUIC" => Theme.Warning, "UDP" => Theme.LegLocal, _ => Theme.T3 };
        _text.Text = label;
        _text.Foreground = tint.Brush;
        _plate.Background = tint.Fade(0.13).Brush;
    }
}
