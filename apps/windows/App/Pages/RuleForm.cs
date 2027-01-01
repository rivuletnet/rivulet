using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;
using Windows.System;

namespace Rivulet.App;

/// <summary>The conditions of a rule, one a row, and whether all of them or any one is asked for.</summary>
/// <param name="wide">There is room for a condition on one line.</param>
public sealed partial class RuleConditions(RulesModel model, bool wide) : StackPanel
{
    private RuleDraft _draft = null!;
    private Action _changed = null!;

    /// <param name="changed">Told when a condition was changed here.</param>
    public void Show(RuleDraft draft, Action changed)
    {
        (_draft, _changed, Spacing) = (draft, changed, wide ? 8 : 9);
        Children.Clear();
        if (draft.Rows.Count > 1 && draft.Extra.Count == 0)
        {
            var either = new Segments<bool>(L.Get("Conditions"), [(false, L.Get("MatchAll")), (true, L.Get("MatchAny"))], draft.Either);
            either.Picked += on =>
            {
                draft.Either = on;
                changed();
            };
            Children.Add(either);
        }
        foreach (var row in draft.Rows) Children.Add(Line(row));
        foreach (string kept in draft.Extra) Children.Add(Build.Wrapping(RuleText.Combined(kept, DeviceShape.Get(draft.Rule, kept)), 13, Theme.Caption).Tip(L.Get("EditOnTheConfigurationPage")));
        if (draft.Rows.Count == 0 && draft.Extra.Count == 0) Children.Add(Build.Text(L.Get("AllConnections")));
        var add = Build.Quiet(Build.Row(6, Symbol.Add.View(11, Theme.AccentText), Build.Text(L.Get("AddCondition"), 13, Theme.AccentText)), null, 8);
        add.Height = 28;
        add.HorizontalAlignment = HorizontalAlignment.Left;
        add.Click += (_, _) =>
        {
            var menu = new MenuFlyout { Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.BottomEdgeAlignedLeft };
            foreach (var (key, label) in Fields(null))
                menu.Items.Add(Build.Item(label, () =>
                {
                    var row = new RuleDraft.Row();
                    row.Become(key, Network);
                    draft.Rows.Add(row);
                    Again(row);
                }));
            menu.ShowAt(add);
        };
        Children.Add(add);
    }

    private string? Network => model.Store.Info?.Network is { } n ? WireEnum<NetworkKind>.Name(n.Kind) : null;

    /// <param name="now">The field a row has, listed even where nobody would choose it.</param>
    private static List<(string Key, string Title)> Fields(string? now)
    {
        var fields = RuleText.Fields.Where(f => f.Key != "package_name" || now == f.Key).Select(f => (f.Key, f.Label)).ToList();
        if (now is not null && fields.All(f => f.Key != now)) fields.Add((now, now));
        return fields;
    }

    /// <summary>Set anew with another row, or a row about something else, which is written next.</summary>
    private void Again(RuleDraft.Row? row)
    {
        Show(_draft, _changed);
        _changed();
        // The keys stay here, and not with the window's first button: where there is something to type, there.
        var line = row is null ? null : Children.OfType<FrameworkElement>().FirstOrDefault(c => ReferenceEquals(c.Tag, row)) as Grid;
        var parts = line is null ? [Children[^1]] : line.Children.OfType<Panel>().SelectMany(g => g.Children).Concat(line.Children).ToList();
        if ((parts.OfType<TextBox>().FirstOrDefault() ?? parts.OfType<Microsoft.UI.Xaml.Controls.Control>().FirstOrDefault()) is { } next)
            next.Loaded += (_, _) => DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, () => next.Focus(next is TextBox ? FocusState.Programmatic : FocusState.Pointer));
    }

    private Grid Line(RuleDraft.Row row)
    {
        bool yes = RuleText.Find(row.Field)?.Kind == RuleText.Kind.Bool;
        var field = SchemaForm.Pick(Fields(row.Field), row.Field, key =>
        {
            row.Become(key, Network);
            Again(row);
        }).Named(L.Get("Conditions"));
        var not = SchemaForm.Pick(yes ? [("true", L.Get("Yes")), ("false", L.Get("No"))] : [("false", L.Get("Yes")), ("true", L.Get("IsNot"))], yes ? (row.Text != "false" != row.Negate ? "true" : "false") : row.Negate ? "true" : "false", key =>
        {
            if (yes) (row.Negate, row.Text) = (false, key); else row.Negate = key == "true";
            _changed();
        }).Named(L.Get("Whether"));
        var drop = Build.IconButton(Symbol.Close, L.Get("Exclude"), () =>
        {
            _draft.Rows.Remove(row);
            Again(null);
        }, 9, 28);
        var values = yes ? null : Values(row);
        Grid line;
        if (wide) line = Build.Columns("150,88,*,auto", 6, field, not, values ?? new Border(), drop);
        else
        {
            line = Build.Columns("*,88,auto", 6, field, not, drop);
            line.RowSpacing = 6;
            line.RowDefinitions.Add(new() { Height = GridLength.Auto });
            line.RowDefinitions.Add(new() { Height = GridLength.Auto });
            if (values is not null)
            {
                Grid.SetColumnSpan(values, 2);
                line.Children.Add(values.At(row: 1));
            }
            else line.RowSpacing = 0;
        }
        foreach (var part in new FrameworkElement[] { field, not, drop }) part.VerticalAlignment = VerticalAlignment.Top;
        drop.Margin = new(0, 2, 0, 0);
        line.Tag = row;
        return line;
    }

    private FrameworkElement Values(RuleDraft.Row row)
    {
        if (model.Choices(row.Field) is { Count: > 0 } choices) return Listed(row, choices);
        bool many = RuleText.ByLine(row.Field);
        var box = new TextBox { Text = row.Text, IsSpellCheckEnabled = false, PlaceholderText = RuleText.Example(row.Field), AcceptsReturn = many, TextWrapping = TextWrapping.Wrap, MaxHeight = 160 }.Watched().Named(L.Get("Value"));
        box.TextChanged += (_, _) =>
        {
            string now = box.Text.ReplaceLineEndings("\n");
            if (now == row.Text) return;
            row.Text = now;
            _changed();
        };
        // What the rule takes from the address of a page is what the box then shows.
        box.LostFocus += (_, _) => Tidy();
        box.Paste += (_, _) => DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, Tidy);
        void Tidy()
        {
            string tidy = RuleText.Domains(row.Field, row.Text);
            if (tidy == row.Text) return;
            box.Text = tidy;
            box.SelectionStart = tidy.Length;
        }
        void Put(string value)
        {
            row.Put(value);
            box.Text = row.Text;
            _changed();
        }
        if (row.Field is "process_name" or "process_path")
        {
            var pick = Build.IconButton(Symbol.Expand, L.Get("ChooseApp"), null, 10, 30);
            pick.VerticalAlignment = VerticalAlignment.Top;
            pick.Flyout = AppPicker.Open(model, app => Put(row.Field == "process_path" ? app.Picture ?? app.Value : app.Value));
            return Build.Columns("*,auto", 2, box, pick);
        }
        if (row.Field == "wifi_ssid" && model.Store.Info?.Network?.WifiName is { Length: > 0 } wifi)
        {
            var here = Build.Quiet(Build.Text(L.Get("UseCurrentWiFi"), 12.5, Theme.AccentText), () => Put(wifi), 8);
            here.Height = 28;
            here.HorizontalAlignment = HorizontalAlignment.Left;
            return Build.Column(3, box, here);
        }
        return box;
    }

    /// <summary>Values there are, to tick instead of typing.</summary>
    private DropDownButton Listed(RuleDraft.Row row, IReadOnlyList<string> choices)
    {
        var said = Build.Text().Whole();
        void Say()
        {
            said.Text = row.Values.Count > 0 ? string.Join(L.Get("ListSeparator"), row.Values.Select(v => RuleText.Shown(row.Field, v))) : L.Get("ChooseOne");
            said.Foreground = (row.Values.Count > 0 ? Theme.T1 : Theme.Caption).Brush;
        }
        Say();
        var ticks = Build.Column(0);
        foreach (string value in choices.Concat(row.Values.Except(choices)))
        {
            var tick = new CheckBox { Content = RuleText.Shown(row.Field, value), IsChecked = row.Values.Contains(value), MinWidth = 0 };
            tick.Click += (_, _) =>
            {
                row.Put(value, tick.IsChecked == true);
                Say();
                _changed();
            };
            ticks.Children.Add(tick);
        }
        return new DropDownButton
        {
            Content = said, HorizontalAlignment = HorizontalAlignment.Stretch, HorizontalContentAlignment = HorizontalAlignment.Left,
            Flyout = Build.Flyout(240, ticks, Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.BottomEdgeAlignedLeft),
        }.Named(L.Get("Value"));
    }
}

/// <summary>The rest of a rule that both of its editors show.</summary>
public static class RuleParts
{
    private const string Rejecting = "\0reject", Dropping = "\0drop";

    /// <summary>Where it sends connections: groups, no proxy, refusing, single nodes.</summary>
    public static ComboBox Way(RulesModel model, RuleDraft draft, Action changed)
    {
        var summary = model.Store.Summary;
        var there = model.Outbounds.Where(o => summary.Find(o)?.Role != Role.Block).ToLookup(o => summary.Find(o)?.Role switch { Role.Group => 0, Role.Direct => 1, _ => 2 });
        List<(string Key, string Title)> ways = [.. there[0].Concat(there[1]).Select(o => (o, model.OutboundLabel(o))), (Rejecting, Words.Blocked), (Dropping, L.Get("Drop")), .. there[2].Select(o => (o, model.OutboundLabel(o)))];
        // Sent to the built-in `block`, it is refused as well.
        string now = draft.Reject ? draft.Drop ? Dropping : Rejecting : summary.Find(draft.Outbound)?.Role == Role.Block ? Rejecting : draft.Outbound;
        if (ways.All(w => w.Key != now)) ways.Add((now, now.Length == 0 ? L.Get("ChooseOne") : model.OutboundLabel(now)));
        return SchemaForm.Pick(ways, now, to =>
        {
            (draft.Reject, draft.Drop) = (to is Rejecting or Dropping, to == Dropping);
            if (!draft.Reject) draft.Outbound = to;
            changed();
        });
    }

    public static ToggleSwitch Switch(bool on, Action<bool> set)
    {
        var toggle = new ToggleSwitch { IsOn = on, OnContent = "", OffContent = "", MinWidth = 0 };
        toggle.Toggled += (_, _) => set(toggle.IsOn);
        return toggle;
    }

    /// <summary>A name on the left and a figure on the right that a click tells more of, or a plain one.</summary>
    public static Button Line(FrameworkElement what, FrameworkElement value, Action click)
    {
        value.HorizontalAlignment = HorizontalAlignment.Right;
        var button = Build.Quiet(Build.Columns("*,auto", 12, what, value), click, 8);
        button.Height = 30;
        return button;
    }
}

/// <summary>A heading of the list of applications, or one of them.</summary>
public sealed record AppLine(string Key, string Text, RuleChoice? App);

/// <summary>The applications a rule can be about: connected lately, running, installed.</summary>
public sealed partial class AppPicker : Grid
{
    private readonly Rows<AppLine> _lines = new(() => new Cells(), l => l.Key) { Passive = l => l.App is null };
    private readonly SearchBox _search = new(L.Get("Filter"), double.NaN);
    private readonly TextBlock _none = Build.Text("", 13, Theme.Caption);
    private IReadOnlyList<(string Title, IReadOnlyList<RuleChoice> Choices)>? _found;

    private AppPicker(RulesModel model, Action<RuleChoice> picked)
    {
        (Width, Height, Padding, RowSpacing) = (320, 400, new(10), 8);
        RowDefinitions.Add(new() { Height = GridLength.Auto });
        RowDefinitions.Add(new());
        _search.VerticalAlignment = VerticalAlignment.Top;
        _search.Changed += _ => Fill();
        _lines.Clicked += line => { if (line.App is { } app) picked(app); };
        // From the search Enter takes the first one, and Down goes into the list.
        _search.KeyDown += (_, e) =>
        {
            if (Composing.IsActive || e.Key is not (VirtualKey.Enter or VirtualKey.Down) || _lines.Items.FirstOrDefault(l => l.App is not null) is not { App: { } first } line) return;
            e.Handled = true;
            if (e.Key == VirtualKey.Enter) picked(first); else _lines.Take(line.Key);
        };
        Children.Add(_search);
        Children.Add(_lines.At(row: 1));
        Children.Add(_none.Align(HorizontalAlignment.Center).At(row: 1));
        Loaded += async (_, _) =>
        {
            _search.Take();
            _found = await model.FindApps();
            Fill();
        };
    }

    public static Flyout Open(RulesModel model, Action<RuleChoice> picked)
    {
        var flyout = new Flyout { Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.BottomEdgeAlignedRight }.Grounded();
        flyout.Opening += (_, _) => flyout.Content = new AppPicker(model, app =>
        {
            flyout.Hide();
            picked(app);
        });
        return flyout;
    }

    private void Fill()
    {
        if (_found is null) return;
        string q = _search.Text.Trim();
        var lines = new List<AppLine>();
        foreach (var (title, choices) in _found)
        {
            var shown = choices.Where(c => q.Length == 0 || c.Title.Contains(q, StringComparison.CurrentCultureIgnoreCase) || c.Value.Contains(q, StringComparison.OrdinalIgnoreCase)).ToList();
            if (shown.Count == 0) continue;
            lines.Add(new("\0" + title, title, null));
            lines.AddRange(shown.Select(c => new AppLine(c.Value.ToLowerInvariant(), c.Title, c)));
        }
        _lines.Show(lines);
        _none.Text = lines.Count > 0 ? "" : L.Get("NoMatchingApps");
    }

    private sealed partial class Cells : Grid, IRow<AppLine>
    {
        private readonly TextBlock _heading = Build.Text("", 12, Theme.Caption, Build.Semibold), _title = Build.Text(), _detail = Build.Text("", 12, Theme.Caption);
        private readonly AppIcon _icon = new(20);
        private readonly Grid _app;

        public Cells()
        {
            _heading.Margin = new(8, 8, 8, 4);
            _app = Build.Columns("auto,*,auto", 10, _icon, _title, _detail);
            (_app.Height, _app.Margin) = (34, new(8, 0, 12, 0));
            _detail.MaxWidth = 120;
            Children.Add(_heading);
            Children.Add(_app);
        }

        public void Show(AppLine line)
        {
            (_heading.Visibility, _app.Visibility) = line.App is null ? (Visibility.Visible, Visibility.Collapsed) : (Visibility.Collapsed, Visibility.Visible);
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(this, line.Text);
            if (line.App is not { } app)
            {
                _heading.Text = line.Text;
                return;
            }
            (_title.Text, _detail.Text) = (app.Title, app.Detail ?? "");
            _icon.Show(FlowOriginKind.App, app.Picture);
        }
    }
}
