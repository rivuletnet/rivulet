using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Rivulet.Control;
using Windows.System;

namespace Rivulet.App;

/// <summary>The rules in the order they are tried, with what each has caught, and the rule sets they use; beside them the one that is looked at.</summary>
public sealed partial class RulesPage : Page
{
    private enum View { Rules, Sets }

    /// <summary>What a target that names a rule set begins with.</summary>
    public const string SetTarget = "set:";
    /// <summary>The page at one of its two lists.</summary>
    public const string RulesTarget = "rules", SetsTarget = "sets";

    /// <summary>The room under a list for what is said at the window's foot.</summary>
    private const double Said = 76;

    private readonly RulesModel _model;
    private readonly Segments<View> _views = new(L.Get("Rules"), [(View.Rules, L.Get("Rules")), (View.Sets, L.Get("RuleSets"))], View.Rules);
    private readonly SearchBox _search;
    private readonly Rows<RuleRow> _rules;
    private readonly Rows<RuleSetStatus> _sets;
    private readonly TextBlock _empty = Build.Text("", 13, Theme.Caption);
    private readonly AnswerBar _answer;
    private readonly Button _add, _update;
    private readonly Border _apart = Build.Divider();
    private readonly TextBlock _addLabel = Build.Text("", 12.5);
    private readonly Beside _beside;
    /// <summary>What is to become of the changes, while it is asked.</summary>
    private Task? _question;
    private int _then;

    public RulesPage(AppContext app) : base(app)
    {
        _model = new(app.Store) { Owning = consequence => CustomizeDialog.Ask(this, consequence), TakingAll = TakeAll, Programs = Installed.Find };
        _model.Asking += () => _question = Ask();
        _model.Did += done => App.Say(done.Text, done.Act.Length > 0 ? done.Act : null, done.Act.Length > 0 ? () => Back(done) : null);
        // The rule that was changed is not under what is said of it.
        _model.Did += _ => DispatcherQueue.TryEnqueue(() => { if (_model.Editing?.Of is { } rule && _model.Layout.Key(rule.Index) is { } key) _rules!.Reveal(key, true); });
        _search = new(Store.Runs ? L.Get("FilterOrLookUpDomainOrIP") : L.Get("Filter"), 220);
        _rules = new(() => new RuleLine(_model), r => r.Key, selection: ListViewSelectionMode.Extended) { Passive = r => r.Origin is null, CanMove = row => row.Origin is { } rule && _model.CanMove(rule), Stays = row => row.IsDefault, Lifted = row => row with { Parted = false }, Foot = Said };
        _sets = new(() => new RuleSetCells(_model), s => s.Name, selection: ListViewSelectionMode.Single) { Foot = Said };
        Menus(_rules, RuleMenu);
        Menus(_sets, SetMenu);
        _rules.Selected += Choose;
        _sets.Selected += () => { if (_sets.Current is { } set) Then(() => _model.ShowSet(set.Name)); };
        _rules.View.KeyDown += (_, e) =>
        {
            if (e.Key != VirtualKey.Delete || e.OriginalSource is TextBox || _rules.Current is not { Origin: { } rule }) return;
            e.Handled = true;
            Remove(rule);
        };
        _rules.Moved += Place;
        foreach (var (key, step) in new[] { (VirtualKey.Up, -1), (VirtualKey.Down, 1) })
            _rules.View.KeyboardAccelerators.Add(Build.Key(key, VirtualKeyModifiers.Menu, () => Step(step)));
        _rules.View.KeyboardAcceleratorPlacementMode = KeyboardAcceleratorPlacementMode.Hidden;
        _views.Picked += view =>
        {
            // The other list, once nothing would be lost with this one.
            _views.Value = view == View.Rules ? View.Sets : View.Rules;
            Then(() => _model.Shut(() =>
            {
                _views.Value = view;
                Turn();
            }));
        };
        _search.Changed += text =>
        {
            _model.Search = text;
            _ = _model.Ask();
            Fill(false);
        };
        _search.Entered += () => _ = _model.Resolve();
        _answer = new(_model);
        _add = Build.Quiet(Build.Row(6, Symbol.Add.View(12, Theme.T2), _addLabel), () => Then(() =>
        {
            if (_views.Value == View.Rules) _model.Add(); else _model.ShowSet(null);
        }), 10);
        _update = Build.Quiet(Build.Row(6, Symbol.Refresh.View(12, Theme.T2), Build.Text(L.Get("UpdateAll"), 12.5)), () => _ = _model.Update(), 10);
        foreach (var button in new[] { _add, _update })
        {
            button.Margin = new(0);
            button.Height = 32;
        }
        // What only one of the lists has stands before the rest, which stays where it is.
        var bar = Build.Row(2, _update, _search, _apart, _add);
        _addLabel.MinWidth = 64 * Math.Max(1, Build.TextScale);
        var head = Build.Columns("auto,*", 16, _views, bar.Align(HorizontalAlignment.Right));
        head.Padding = new(16, 0, 16, 0);
        head.Height = 50;
        RowDefinitions.Add(new() { Height = GridLength.Auto });
        RowDefinitions.Add(new());
        Children.Add(head);
        _beside = new(Build.Rows("auto,*", 0, _answer, new Grid { Children = { _rules, _sets, _empty.Align(HorizontalAlignment.Center) } }), head);
        _beside.Shifted += Shift;
        Children.Add(Build.Sheet(_beside).At(row: 1));
        foreach (var list in new[] { _rules.View, _sets.View })
            list.KeyDown += (_, e) =>
            {
                if (e.Key != VirtualKey.Enter || e.Handled || e.OriginalSource is TextBox || _beside.Panel is not { } panel) return;
                e.Handled = true;
                panel.Take();
            };
        KeyDown += (_, e) =>
        {
            if (e.Key != VirtualKey.Escape || Composing.IsActive || _model.Editing is null && _model.SetEditing is null) return;
            e.Handled = true;
            Then(() => _model.Shut());
        };
        Turn();
    }

    private static void Menus<T>(Rows<T> rows, Func<T, MenuFlyout> menu) where T : class
    {
        rows.View.RightTapped += (_, e) =>
        {
            if (rows.ItemOf(e.OriginalSource) is { } item && menu(item) is { Items.Count: > 0 } made) made.ShowAt(rows.View, new FlyoutShowOptions { Position = e.GetPosition(rows.View) });
        };
        rows.View.ContextRequested += (_, e) =>
        {
            if (e.TryGetPosition(rows.View, out Windows.Foundation.Point _) || rows.ItemOf(e.OriginalSource) is not { } item || menu(item) is not { Items.Count: > 0 } made) return;
            e.Handled = true;
            made.ShowAt((FrameworkElement)e.OriginalSource);
        };
    }

    protected override void Open(object? target)
    {
        _model.Changed += Refill;
        Store.LatencyChanged += _rules.Refresh;
        _model.Open();
        if (target is SetsTarget) _views.Value = View.Sets;
        else if (target is RulesTarget) _views.Value = View.Rules;
        else if (target is string s && s.StartsWith(SetTarget, StringComparison.Ordinal))
        {
            _views.Value = View.Sets;
            _model.ShowSet(s[SetTarget.Length..]);
            if (_model.SetEditing?.Name is { } name) DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, () => _sets.Center(name));
        }
        else if (target is string text) _search.Text = text;
        Turn();
    }

    protected override void Close()
    {
        _model.Changed -= Refill;
        Store.LatencyChanged -= _rules.Refresh;
        _model.Close();
    }

    protected override void Age() => Refill();

    public override object? Spot => _views.Value == View.Rules ? RulesTarget : SetsTarget;

    public override void Find() => _search.Take();

    public override double Aside => _beside.Room;

    public override bool CanUndo => _model.Last is not null && FocusManager.GetFocusedElement(XamlRoot) is not (TextBox or RichEditBox);

    public override void Undo()
    {
        if (_model.Last is { } done) Back(done);
    }

    private async void Back(RuleDone done)
    {
        await _model.Undo(done);
        // In the place of what was said of it, whether that was pressed there or by key.
        if (Store.ActionError is null) App.Say(L.Get("CompletedPrefix") + done.Act, null, null);
    }

    // Leaving what is changed

    public override bool Holds => _model.Holds;

    public override async Task<bool> Leave()
    {
        while (_model.Saving) await Task.Delay(30);
        if (_question is { IsCompleted: false }) return false;
        bool gone = false;
        _model.Leave(() => gone = true);
        if (!gone && _question is { } question) await question;
        return gone;
    }

    /// <summary>Does it once what is on its way into the configuration is there. Of several things asked for meanwhile the last one counts.</summary>
    private async void Then(Action act)
    {
        int then = ++_then;
        while (_model.Saving) await Task.Delay(30);
        if (then == _then) act();
        // Where it is asked first, the list still has the one that shows.
        Mark();
    }

    private async Task Ask()
    {
        if (!EditorDialog.CanOpen(this))
        {
            _model.Stay();
            return;
        }
        bool note = _model.Noting?.Changed == true, set = _model.SetEditing is not null, added = !note && (set ? _model.SetEditing!.Name is null : _model.Editing?.IsNew == true);
        string keep = note || set || _model.Usual == Life.Always ? added ? L.Get("Add") : L.Get("Save") : L.Get("Temporary") + Life.Hour.Label();
        var answer = await new ContentDialog
        {
            XamlRoot = XamlRoot, RequestedTheme = ActualTheme, Title = _model.Question, PrimaryButtonText = keep, SecondaryButtonText = added ? L.Get("DonTAdd") : L.Get("DonTSave"), CloseButtonText = L.Get("KeepEditing"),
            DefaultButton = ContentDialogButton.Primary, PrimaryButtonStyle = Build.Style("AccentButtonStyle"), IsPrimaryButtonEnabled = _model.Keepable,
        }.ShowAsync();
        if (answer == ContentDialogResult.Primary) await _model.Keep();
        else if (answer == ContentDialogResult.Secondary) _model.GiveUp();
        else
        {
            _model.Stay();
            if (note && _model.Noting is { } writing && _rules.Items.FirstOrDefault(r => r.Seam?.At == writing.At) is { } row) (_rules.RowOf(row.Key) as RuleLine)?.Take();
        }
    }

    private async Task<bool> TakeAll() => EditorDialog.CanOpen(this) && await new ContentDialog
    {
        XamlRoot = XamlRoot, RequestedTheme = ActualTheme, Title = RuleWords.Of("all_prompt"), PrimaryButtonText = L.Get("Continue"), CloseButtonText = L.Get("Cancel"), DefaultButton = ContentDialogButton.Close,
    }.ShowAsync() == ContentDialogResult.Primary;

    // The lists

    /// <summary>One chosen rule is the one that shows; several are for the menu.</summary>
    private void Choose()
    {
        var chosen = _rules.Chosen.Where(r => r.Origin is not null).ToList();
        if (chosen.Count == 1) Then(() => _model.Show(chosen[0].Place));
        else if (chosen.Count > 1 && (_model.Editing is not null || _model.Noting is not null))
        {
            List<string> keys = [.. chosen.Select(r => r.Key)];
            Then(() => _model.Shut(() => _rules.SelectAll(keys)));
        }
        else if (chosen.Count == 0) Mark();
    }

    /// <summary>The row of what shows is the chosen one.</summary>
    private void Mark()
    {
        string? key = _model.Editing?.Of is { } rule ? _model.Layout.Key(rule.Index) : null;
        if (key is not null || _rules.Chosen.Count < 2) _rules.Select(key);
        _sets.Select(_model.SetEditing?.Name);
    }

    private void Turn()
    {
        bool rules = _views.Value == View.Rules;
        _addLabel.Text = L.Get(rules ? "AddRule" : "AddRuleSet");
        AutomationProperties.SetName(_add, _addLabel.Text);
        _rules.Visibility = rules ? Visibility.Visible : Visibility.Collapsed;
        _sets.Visibility = rules ? Visibility.Collapsed : Visibility.Visible;
        _update.Visibility = rules || !Store.Runs ? Visibility.Collapsed : Visibility.Visible;
        Fill(false);
    }

    private void Refill() => Fill(true);

    /// <param name="glide">Rows go to where they are now; what is searched for is there at once.</param>
    private void Fill(bool glide)
    {
        Stand(_model.Ready);
        // Until it is read there is no telling how many there are.
        _views.SetLabel(View.Rules, Store.Config is null ? L.Get("Rules") : $"{L.Get("Rules")} {_model.Rules.Count}");
        _views.SetLabel(View.Sets, _model.SetsKnown ? $"{L.Get("RuleSets")} {_model.SetCount}" : L.Get("RuleSets"));
        var rules = _model.Shown;
        var sets = _model.Sets;
        void Lay()
        {
            _rules.Show(rules);
            _rules.Refresh();
        }
        string? at = _model.Noting is { } note ? _model.Layout.Key(note.At) : _model.Editing?.Of is { } edited ? _model.Layout.Key(edited.Index) : null;
        _spot = at ?? _spot;
        _setSpot = _model.SetEditing?.Name ?? _setSpot;
        bool had = Has(this);
        if (glide && _rules.Visibility == Visibility.Visible) _rules.Glide(Lay); else Lay();
        _rules.Movable = !_model.IsFiltered && _model.Writes;
        _sets.Show(sets);
        _sets.Refresh();
        bool showing = _views.Value == View.Rules;
        // The rule sets of a followed configuration are the other device's; a temporary rule is this one's.
        _add.Visibility = Store.Followed && !showing ? Visibility.Collapsed : Visibility.Visible;
        _apart.Visibility = _add.Visibility;
        _answer.Show(showing);
        _empty.Text = showing ? _model.Rules.Count == 0 || rules.Count > 0 ? "" : L.Get("NoMatchingRules") : !_model.SetsKnown || sets.Count > 0 ? "" : _model.SetCount > 0 ? L.Get("NoMatchingRuleSets") : L.Get("NoRuleSets");
        object? open = (object?)_model.Editing ?? _model.SetEditing;
        bool came = !ReferenceEquals(open, _open);
        _open = open;
        _beside.Show(open, () => _model.SetEditing is { } set ? new RuleSetPanel(_model, set, RemoveSet) : _model.Editing is { IsNew: true } added ? new RuleAddPanel(App, _model, added) : new RulePanel(App, _model, _model.Editing!, Remove));
        Mark();
        // What had the keys is gone: the row it was about has them, and not the window's first button.
        if (had) DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, () =>
        {
            if (Has(this) && (open is not null || !Has(_beside.Panel)) || !EditorDialog.CanOpen(this)) return;
            if (_views.Value == View.Rules) _rules.Take(_spot ?? "", FocusState.Pointer); else _sets.Take(_setSpot ?? "", FocusState.Pointer);
        });
        if (came && _model.Editing?.Of is { } shown && _model.Layout.Key(shown.Index) is { } key) _rules.Reveal(key);
        if (showing && rules.FirstOrDefault(r => r.Matched) is { } matched && matched.Key != _revealed) _rules.Reveal(_revealed = matched.Key);
        else if (_model.Answer is null) _revealed = null;
    }

    private object? _open;
    private string? _revealed;
    /// <summary>The rule that was looked at last, or whose comment was written, and the set.</summary>
    private string? _spot, _setSpot;

    private bool Has(DependencyObject? place)
    {
        var at = XamlRoot is { } root ? FocusManager.GetFocusedElement(root) as DependencyObject : null;
        while (at is not null && at != place) at = Microsoft.UI.Xaml.Media.VisualTreeHelper.GetParent(at);
        return at is not null;
    }

    // Moving

    private void Place(RuleRow row, int to)
    {
        // Among the lines the file has: one for a comment only begun is not there.
        var known = _model.Layout.Lines.Select(l => l.Key).ToHashSet();
        int at = _rules.Items.Take(to).Count(r => known.Contains(r.Key));
        if (row.Origin is { } rule && _model.CanMove(rule) && _model.Layout.Dropped(rule.Index, at) is { } place) _ = _model.Move(rule.Index, place);
        // Back in line, whatever was let go of where.
        else Fill(true);
    }

    private async void Step(int by)
    {
        if (_rules.Current is not { Origin: { } rule } row || !_model.CanMove(rule) || _model.Layout.Step(rule.Index, by) is not { } place) return;
        var moving = _model.Move(rule.Index, place);
        _rules.Take(row.Key);
        await moving;
    }

    // Menus

    private MenuFlyout RuleMenu(RuleRow row)
    {
        var menu = new MenuFlyout();
        if (row.Origin is not { } rule)
        {
            if (row.IsDefault) menu.Items.Add(Build.Item(L.Get("AddRuleAbove"), () => Then(() => _model.Add(_model.Rules.Count, true)), Symbol.Add));
            return menu;
        }
        var chosen = _rules.Chosen.Select(r => r.Origin).OfType<RuleOrigin>().ToList();
        if (!chosen.Contains(rule)) chosen = [rule];
        void Part() => menu.Items.Add(new MenuFlyoutSeparator());
        if (chosen.Count == 1)
        {
            if (rule.Overlay is { } temporary)
            {
                if (RerouteMenu.Keep(this, App, temporary) is { } keep) menu.Items.Add(keep);
                menu.Items.Add(Build.Item(L.Get("UndoThisTemporaryRule"), () => On(rule, () => _ = _model.End(rule)), Symbol.Undo));
            }
            else
            {
                bool off = RuleText.Disabled(rule.Rule);
                if (_model.Owns(rule)) menu.Items.Add(Build.Item(off ? L.Get("Enable") : L.Get("Disable"), () => On(rule, () => _ = _model.Turn(rule, off)), off ? Symbol.Play : Symbol.Pause));
                if (_model.Owns(rule) || _model.Runs) menu.Items.Add(Build.Item(L.Get("DeleteDialog"), () => Remove(rule), Symbol.Delete));
            }
            Part();
            menu.Items.Add(Build.Item(L.Get("AddRuleAbove"), () => Then(() => _model.Add(rule.Index)), Symbol.Add));
            menu.Items.Add(Build.Item(L.Get("AddRuleBelow"), () => Then(() => _model.Add(rule.Index + 1, true)), Symbol.Add));
            if (_model.CanNote(chosen)) menu.Items.Add(Build.Item(RuleWords.Of(_model.IsTitled(chosen) ? "edit_above" : "note_above"), () => Then(() => _model.Note(chosen)), Symbol.Edit));
            if (_model.Owns(rule) && !_model.IsFiltered)
            {
                MenuFlyoutItem up = Build.Item(L.Get("MoveUp"), () => Move(rule, -1), Symbol.Up, _model.CanMove(rule) && _model.Layout.Step(rule.Index, -1) is not null), down = Build.Item(L.Get("MoveDown"), () => Move(rule, 1), Symbol.Down, _model.CanMove(rule) && _model.Layout.Step(rule.Index, 1) is not null);
                (up.KeyboardAcceleratorTextOverride, down.KeyboardAcceleratorTextOverride) = ("Alt+↑", "Alt+↓");
                menu.Items.Add(up);
                menu.Items.Add(down);
            }
            Part();
        }
        else if (_model.CanNote(chosen))
        {
            menu.Items.Add(Build.Item(RuleWords.Of(_model.IsTitled(chosen) ? "edit_above" : "note_group"), () => Then(() => _model.Note(chosen)), Symbol.Edit));
            Part();
        }
        menu.Items.Add(Build.Item(L.Get("CopyRule"), () => Build.Copy(string.Join('\n', chosen.OrderBy(r => r.Index).Select(r => r.Rule.GetRawText()))), Symbol.Copy));
        return menu;
    }

    private void Move(RuleOrigin rule, int by)
    {
        if (_model.Layout.Step(rule.Index, by) is { } place) _ = _model.Move(rule.Index, place);
    }

    /// <summary>Done to the rule whose changes are not saved, those are asked about first.</summary>
    private void On(RuleOrigin rule, Action act) => Then(() =>
    {
        if (_model.Editing?.Of?.Index == rule.Index) _model.Leave(act); else act();
    });

    private void Remove(RuleOrigin rule) => On(rule, async () =>
    {
        if (rule.Overlay is not null)
        {
            await _model.End(rule);
            return;
        }
        bool owns = _model.Owns(rule);
        if (!owns && !_model.Runs || !EditorDialog.CanOpen(this)) return;
        string passing = L.Get("TemporarilyRemove") + Life.Hour.Label();
        var dialog = new ContentDialog
        {
            XamlRoot = XamlRoot, RequestedTheme = ActualTheme, Title = L.F("DeleteRule", RuleText.Title(rule.Rule)), PrimaryButtonText = owns ? L.Get("DeleteFromConfigurationFile") : passing, SecondaryButtonText = owns && _model.Runs ? passing : "", CloseButtonText = L.Get("Cancel"),
            DefaultButton = ContentDialogButton.Close,
        };
        var answer = await dialog.ShowAsync();
        if (answer != ContentDialogResult.None) await _model.Delete(rule, owns && answer == ContentDialogResult.Primary);
    });

    private async void RemoveSet(string name)
    {
        if (await ChangeDialog.Remove(this, Store, "rule_sets", name)) _model.SetDeleted();
    }

    private MenuFlyout SetMenu(RuleSetStatus set)
    {
        var menu = new MenuFlyout();
        if (Store.Runs) menu.Items.Add(Build.Item(L.Get("UpdateAction"), () => _ = _model.Update(set.Name), Symbol.Refresh, set.Type == RuleSetType.Remote && !_model.IsUpdating(set.Name)));
        menu.Items.Add(Build.Item(set.Type == RuleSetType.Local ? L.Get("CopyPath") : L.Get("CopyAddress"), () => Build.Copy(set.Source), Symbol.Copy));
        if (!_model.Writes) return menu;
        menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(Build.Item(L.Get("DeleteDialog"), () => Then(() => _model.Leave(() => RemoveSet(set.Name))), Symbol.Delete));
        return menu;
    }
}

/// <summary>Where the destination asked about goes, above the rules.</summary>
public sealed partial class AnswerBar : Grid
{
    private readonly RulesModel _model;
    private readonly TextBlock _where = Build.Text("", 13.5, null, Build.Semibold), _way = Build.Text(), _rule = Build.Text("", 12.5, Theme.Caption), _note = Build.Text("", 12.5, Theme.Caption);

    private readonly Button _add, _resolve;

    public AnswerBar(RulesModel model)
    {
        _model = model;
        Height = 44;
        Background = Theme.Accent.Fade(0.07, 0.12).Brush;
        BorderBrush = Theme.Line.Brush;
        BorderThickness = new(0, 0, 0, 1);
        _add = new() { Content = L.Get("RerouteDialog"), FontSize = 12.5, Height = 28, Padding = new(12, 0, 12, 0) };
        _add.Click += (_, _) => _model.AddDestination();
        _resolve = new() { Content = Words.Text(TextTable.Stage, "resolve"), FontSize = 12.5, Height = 28, Padding = new(12, 0, 12, 0) };
        _resolve.Click += (_, _) => _ = _model.Resolve();
        var row = Build.Columns("auto,auto,auto,auto,*,auto", 12, _where.Whole(), Symbol.Right.View(9, Theme.T3), _way.Whole(), _rule.Whole(), _note.Whole(), Build.Row(8, _resolve, _add));
        row.Margin = new(20, 0, 20, 0);
        Children.Add(row);
    }

    public void Show(bool on)
    {
        var answer = _model.Answer;
        Visibility = on && (answer is not null || _model.Unanswered is not null) ? Visibility.Visible : Visibility.Collapsed;
        _where.Text = answer?.Destination ?? RuleText.Destination(_model.Search) ?? "";
        // Without a way to show, what keeps it from one stands there.
        bool open = answer is { Rejected: false, Way.Count: 0 };
        _way.Text = answer is null ? "" : answer.Rejected ? Words.Blocked : open ? answer.Note ?? "" : string.Join(" → ", answer.Way.Select(_model.OutboundLabel));
        _way.Foreground = (answer?.Rejected == true ? Theme.Warning : Theme.T1).Brush;
        _rule.Text = answer is { Decided: true } ? _model.AnswerRule : "";
        _add.Visibility = answer is null ? Visibility.Collapsed : Visibility.Visible;
        _note.Text = _model.Unanswered ?? (open ? "" : answer?.Note ?? "");
        _resolve.Visibility = answer?.Unresolved == true ? Visibility.Visible : Visibility.Collapsed;
        _resolve.IsEnabled = !_model.Resolving;
    }
}
