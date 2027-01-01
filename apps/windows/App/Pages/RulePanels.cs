using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>Words of the rules page that all apps share.</summary>
internal static class RuleWords
{
    public static string Of(string key) => Words.Text(TextTable.Message, "rule." + key);
}

/// <summary>What the panels of a rule there is and of a new one have in common.</summary>
public abstract partial class RuleEditor(AppContext app, RulesModel model, RuleEditing edit) : EditorPanel(() => model.Shut())
{
    protected const double Labels = 84;
    protected static readonly IReadOnlyList<Life> Passing = [Life.HalfHour, Life.Hour, Life.Day];

    protected AppContext App => app;
    protected RulesModel Model => model;
    protected RuleEditing Edit => edit;
    private Button? _reach;
    private readonly TextBlock _count = Build.Text("", 13, Theme.Caption);

    protected void Touch() => model.Touch();

    protected SchemaForm Form() => new(model.Store.Catalog, [], Touch, Labels);

    /// <summary>Its name and what is written of it.</summary>
    protected void Named(SchemaForm form)
    {
        var draft = edit.Draft;
        form.Text(L.Get("Name"), draft.Name, "", t => draft.Name = t);
        // Only the file has comments.
        if (edit.Of?.Overlay is not null) return;
        if (!model.Writes)
        {
            if (draft.Comment.Length == 0) return;
            var said = Build.Wrapping(draft.Comment);
            said.IsTextSelectionEnabled = true;
            form.Row(L.Get("Comment"), said);
            return;
        }
        var box = new TextBox { Text = draft.Comment, AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, IsSpellCheckEnabled = false, MaxHeight = 200, PlaceholderText = RuleWords.Of("add_note") }.Watched();
        box.TextChanged += (_, _) =>
        {
            string now = box.Text.ReplaceLineEndings("\n");
            if (now == draft.Comment.ReplaceLineEndings("\n")) return;
            draft.Comment = now;
            Touch();
        };
        form.Row(L.Get("Comment"), box);
    }

    /// <summary>The latest connections that go another way once this is saved: how many, and which on a click.</summary>
    protected void Reach(SchemaForm form)
    {
        _reach = RuleParts.Line(Build.Text(RuleWords.Of("affected")), _count, () =>
        {
            if (edit.Session.Route is not { } route) return;
            var list = Build.Column(8);
            foreach (var (what, change, times) in RouteText.Changes(model.Store, route))
                list.Children.Add(Build.Columns("*,auto,30", 12, Build.Text(what, 12.5).Whole(), Build.Text(change, 12.5, Theme.AccentText), Build.Text(times > 1 ? $"×{times}" : "", 12, Theme.Caption)));
            Build.Flyout(360, list, Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.Left).ShowAt(_reach);
        });
        form.Children.Add(_reach);
        Reached();
    }

    protected void Reached()
    {
        if (_reach is null) return;
        int changed = model.Restored || !edit.Changed ? 0 : edit.Session.Route?.Changed.Count ?? 0;
        _reach.Visibility = changed > 0 ? Visibility.Visible : Visibility.Collapsed;
        if (changed > 0) _count.Text = L.Count("Entry", (ulong)changed, grouped: true);
    }

    protected void Foot()
    {
        if (!edit.IsNew && !edit.Changed && !model.Restored)
        {
            Bar(null);
            return;
        }
        if (model.Restored)
        {
            Bar(new(null, false, false, false, L.Get("Restored")));
            return;
        }
        bool lasting = model.Lasting(edit);
        // Nothing is wrong with a new rule that is not finished yet.
        string? problem = edit.IsNew && !(edit.Draft.Rows.Count > 0 && edit.Draft.Rows.TrueForAll(r => r.Values.Count > 0)) ? null : model.Problem(edit);
        Bar(new(lasting ? edit.IsNew ? L.Get("Add") : L.Get("Save") : L.Get("Temporary") + Life.Hour.Label(), model.Savable(edit) && (lasting || model.Passing(edit)), !edit.IsNew, model.Saving,
            model.Saving ? null : edit.Error ?? problem, edit.Error is null ? null : Theme.Danger, model.Passing(edit)));
    }

    protected override void Keep() => _ = model.Save(model.Usual);
    protected override void GiveUp() => model.Discard();
    protected override IEnumerable<MenuFlyoutItem> Ways() =>
        Passing.Where(l => model.Lasting(edit) || l != Life.Hour).Select(l => Build.Item(L.Get("Temporary") + l.Label(), () => _ = model.Save(l)));
}

/// <summary>A rule beside the list: what it is called, what it asks for, where that goes, and what it caught.</summary>
public sealed partial class RulePanel(AppContext app, RulesModel model, RuleEditing edit, Action<RuleOrigin> delete) : RuleEditor(app, model, edit)
{
    private RuleDraft? _draft;
    private bool _more;
    private TextBlock _hits = null!, _last = null!;
    private Part _recent = null!;
    private StackPanel? _end;
    private string? _said;

    public override void Fill()
    {
        if (Edit.Of is not { } rule) return;
        if (!ReferenceEquals(_draft, Edit.Draft)) Lay(rule);
        var about = Model.About(rule);
        string? trouble = about.Trouble is { Never: true } t && !RuleText.Disabled(rule.Rule) ? t.Words : null;
        string left = rule.Overlay is not { } overlay ? "" : overlay.ExpiresAtMs is { } until ? Words.Expires(Format.Until(until, Clock.Now)) : L.Get("TemporaryLabel");
        string said = Words.Join(L.F("NumberedRule", rule.Index + 1), RuleText.Disabled(rule.Rule) ? L.Get("Disabled") : null, trouble);
        if (_said != RuleText.Title(rule.Rule) + said + left)
        {
            _said = RuleText.Title(rule.Rule) + said + left;
            var tint = Theme.Temporary.Mix(Theme.T1, 0.45, 0);
            var note = Build.Text(said, 12, Theme.Caption).Whole();
            Title(RuleText.Title(rule.Rule), left.Length == 0 ? [note] : [note, Symbol.Clock.View(12, tint), Build.Text(left, 12, tint)]);
        }
        _hits.Text = !Model.HitsKnown ? "" : Format.Count(about.Hit?.Hits ?? 0);
        _last.Text = !Model.HitsKnown ? "" : about.Hit?.LastHitMs is { } last ? Format.Ago(last, Clock.Now) : L.Get("NeverMatched");
        if (Model.Recent is { } recent) _recent.Show(string.Join('\n', recent.Select(r => $"{r.Host}\t{Ago(r)}")), () => Latest(recent));
        // All that comes under the form comes at once, with the connections in their place.
        if (_end is { Opacity: 0 } end && (Model.Recent is not null || !Model.Runs || !Model.Store.Status.IsOpen))
        {
            end.IsHitTestVisible = true;
            Motion.Fade(end, 1);
        }
        Reached();
        Foot();
    }

    private static string Ago(FlowRow row) => Format.Ago(row.Flow.EndedMs ?? row.Flow.StartedMs, Clock.Now);

    private void Lay(RuleOrigin rule)
    {
        var draft = _draft = Edit.Draft;
        var form = Form();
        Named(form);
        form.Heading(L.Get("Conditions"));
        var conditions = new RuleConditions(Model, false);
        conditions.Show(draft, Touch);
        form.Children.Add(conditions);
        form.Children.Add(new Border { Height = 2 });
        form.Row(L.Get("RouteTo"), RuleParts.Way(Model, draft, Touch));
        form.More(L.Get("MoreSettings"), true, more =>
        {
            if (rule.Overlay is { } overlay)
            {
                List<(string, string)> lives = [("", overlay.ExpiresAtMs is { } until ? Words.Expires(Format.Until(until, Clock.Now)) : L.Get("NeverExpires")), .. Passing.Select(l => ($"{l}", L.Get("FromNow") + l.Label()))];
                if (Model.CanKeep(rule)) lives.Add(($"{Life.Always}", RuleWords.Of("forever")));
                more.Row(L.Get("Lifetime"), SchemaForm.Pick(lives, $"{draft.Lasts}", key =>
                {
                    draft.Lasts = key.Length == 0 ? null : Enum.Parse<Life>(key);
                    Touch();
                }));
            }
            more.Row(L.Get("ResolveDomainFirst"), RuleParts.Switch(draft.Resolve, on =>
            {
                draft.Resolve = on;
                Touch();
            }), L.Get("AlsoCheckIPConditionsForDomains"));
            if (rule.Overlay is null) more.Row(L.Get("Disable"), RuleParts.Switch(draft.Disabled, on =>
            {
                draft.Disabled = on;
                Touch();
            }));
            Reach(more);
        }, _more, on => _more = on);
        _end = Build.Column(9);
        (_hits, _last, _recent) = (Build.Text("", 13, Theme.Caption), Build.Text("", 13, Theme.Caption), new());
        if (Model.Runs)
        {
            var hits = Form();
            hits.Children.Add(new Border { Height = 0 });
            hits.Heading(L.Get("Matches"));
            foreach (var (name, figure) in new[] { (L.Get("Count"), _hits), (L.Get("LastTime"), _last) })
            {
                figure.HorizontalAlignment = HorizontalAlignment.Right;
                hits.Children.Add(Build.Columns("*,auto", 12, Build.Text(name), figure).Sized(height: 24));
            }
            hits.Children.Add(_recent);
            _end.Children.Add(hits);
        }
        if (rule.Overlay is not null) _end.Children.Add(NodeDialog.Removing(L.Get("UndoThisTemporaryRule"), () => Model.Shut(() => _ = Model.End(rule))));
        else if (Model.Owns(rule)) _end.Children.Add(NodeDialog.Removing(L.Get("DeleteThisRule"), () => delete(Edit.Of ?? rule)));
        else if (Model.Runs) _end.Children.Add(NodeDialog.Removing(L.Get("TemporarilyRemove") + Life.Hour.Label(), () => _ = Model.Delete(Edit.Of ?? rule, false)));
        // The connections are read first: what stands under them would move.
        if (Model.Runs && Model.Recent is null) (_end.Opacity, _end.IsHitTestVisible) = (0, false);
        form.Children.Add(_end);
        Put(form);
    }

    private StackPanel Latest(IReadOnlyList<FlowRow> rows)
    {
        var list = Build.Column(0);
        foreach (var row in rows)
        {
            var host = Build.Text(row.Host).Whole();
            var line = RuleParts.Line(host, Build.Text(Ago(row), 12.5, Theme.Caption), () => App.Go(PageKind.Insight, row.Names.Site));
            list.Children.Add(line.Tip(L.Get("ViewInInsights")));
        }
        return list;
    }
}

/// <summary>A new rule beside the list: what it is about, then where that goes.</summary>
public sealed partial class RuleAddPanel : RuleEditor
{
    private readonly Part _about = new(), _lately = new(), _place = new();
    private readonly RuleAdding _adding;
    private TextBox? _typed;

    public RuleAddPanel(AppContext app, RulesModel model, RuleEditing edit) : base(app, model, edit)
    {
        _adding = edit.Adding!;
        Title(L.Get("AddRule"));
        var form = Form();
        form.Children.Add(_about);
        form.Children.Add(_lately);
        form.Children.Add(new Border { Height = 2 });
        form.Row(L.Get("RouteTo"), RuleParts.Way(model, edit.Draft, Touch));
        form.Children.Add(_place);
        form.More(L.Get("MoreSettings"), true, more =>
        {
            Named(more);
            more.Row(L.Get("ResolveDomainFirst"), RuleParts.Switch(edit.Draft.Resolve, on =>
            {
                edit.Draft.Resolve = on;
                Touch();
            }), L.Get("AlsoCheckIPConditionsForDomains"));
            Reach(more);
        });
        Put(form);
    }

    public override void Fill()
    {
        _about.Show(_adding.About, About);
        // A thing picked from the list is what the box says then.
        if (_typed is not null && _typed.Text != _adding.Typed && !ReferenceEquals(FocusManager.GetFocusedElement(XamlRoot), _typed)) _typed.Text = _adding.Typed;
        var shown = Listed();
        _lately.Show(string.Join('\n', shown.Select(c => $"{c.Value}\t{c.Title}\t{c.Picture}")) + $"\n\n{_adding.About} {_adding.Chosen?.Value}", () => shown.Count == 0 ? null : Lately(shown));
        int last = Model.Rules.Count;
        _place.Show((Edit.At, _adding.Natural, last), () =>
        {
            int[] places = [.. new[] { 0, _adding.Natural ?? last, Edit.At, last }.Distinct().Order()];
            var form = Form();
            form.Row(L.Get("Position"), SchemaForm.Pick([.. places.Select(p => ($"{p}", Model.PlaceText(p)))], $"{Edit.At}", key => Model.PlaceAt(int.Parse(key, System.Globalization.CultureInfo.InvariantCulture))));
            return form;
        });
        Reached();
        Foot();
    }

    private UIElement About()
    {
        _typed = null;
        if (_adding.About == RuleAbout.Other)
        {
            var conditions = new RuleConditions(Model, false);
            conditions.Show(Edit.Draft, Touch);
            return conditions;
        }
        var kinds = new Segments<RuleAbout>(L.Get("Conditions"), [(RuleAbout.Site, Words.Kind(ConclusionObjectKind.Site)), (RuleAbout.App, Words.Kind(ConclusionObjectKind.App)), (RuleAbout.RuleSet, Words.RuleSet), (RuleAbout.Protocol, L.Get("Protocol"))], _adding.About) { Margin = new(-12, 0, 0, 0) };
        kinds.Picked += Model.Choose;
        var form = Form();
        form.Children.Add(kinds);
        switch (_adding.About)
        {
            case RuleAbout.Site or RuleAbout.App:
                bool app = _adding.About == RuleAbout.App;
                var box = _typed = new TextBox { Text = _adding.Typed, IsSpellCheckEnabled = false, PlaceholderText = app ? "curl.exe" : "example.com" }.Watched();
                box.TextChanged += (_, _) => { if (box.Text != _adding.Typed) Model.Type(box.Text); };
                box.Loaded += (_, _) => box.Focus(FocusState.Programmatic);
                if (app)
                {
                    var pick = Build.IconButton(Symbol.Expand, L.Get("ChooseApp"), null, 10, 30);
                    pick.Flyout = AppPicker.Open(Model, Pick);
                    form.Row(L.Get("ProcessName"), Build.Columns("*,auto", 2, box, pick));
                }
                else form.Row(L.Get("DomainOrIP"), box);
                break;
            case RuleAbout.RuleSet:
                form.Row(Words.RuleSet, SchemaForm.Pick([("", L.Get("ChooseOne")), .. Model.AllSets.Select(s => (s.Name, s.Name))], _adding.Typed, Model.Type));
                break;
            default:
                var known = KnownProtocol.All.SelectMany(g => g).ToList();
                form.Row(L.Get("Protocol"), SchemaForm.Pick([("", L.Get("ChooseOne")), .. known.Select(k => (k.Title, k.Detail is { } port ? $"{k.Title}　{port}" : k.Title))], _adding.Protocol?.Title ?? "", key =>
                {
                    if (known.Find(k => k.Title == key) is { } one) Model.Choose(one);
                }));
                break;
        }
        // Seldom, and for those who look for it.
        var other = Build.Quiet(Build.Text(RuleWords.Of("other"), 12.5, Theme.Caption), () => Model.Choose(RuleAbout.Other), 6);
        (other.Height, other.HorizontalAlignment) = (26, HorizontalAlignment.Right);
        form.Children.Add(other);
        return form;
    }

    private void Pick(RuleChoice choice)
    {
        Model.Choose(choice);
        if (_typed is not null) _typed.Text = _adding.Typed;
    }

    /// <summary>What was connected lately, narrowed by what is typed. Among the apps the others there are, once something is typed.</summary>
    private List<RuleChoice> Listed()
    {
        IReadOnlyList<RuleChoice> all = _adding.About switch { RuleAbout.Site => _adding.Sites ?? [], RuleAbout.App => _adding.Apps ?? [], _ => [] };
        string typed = _adding.Chosen is null ? _adding.Typed.Trim() : "";
        if (_adding.About == RuleAbout.App && (typed.Length > 0 || all.Count == 0)) all = [.. all, .. _adding.Running, .. _adding.Installed];
        return [.. all.Where(c => typed.Length == 0 || c.Title.Contains(typed, StringComparison.CurrentCultureIgnoreCase) || c.Value.Contains(typed, StringComparison.OrdinalIgnoreCase)).Take(5)];
    }

    private StackPanel Lately(List<RuleChoice> shown)
    {
        var list = Build.Column(0);
        if (shown.TrueForAll(c => c.Known)) list.Children.Add(Build.Text(L.Get("RecentConnections"), 12.5, Theme.Caption, Build.Semibold).Margin(0, 4, 0, 4));
        foreach (var choice in shown)
        {
            FrameworkElement picture;
            if (_adding.About == RuleAbout.App)
            {
                var icon = new AppIcon(18);
                icon.Show(FlowOriginKind.App, choice.Picture);
                picture = icon;
            }
            else
            {
                var icon = new SiteIcon(App.Icons, 18);
                icon.Show(choice.Title, choice.Picture);
                picture = icon;
            }
            bool on = _adding.Chosen == choice;
            var detail = Build.Text(choice.Detail ?? "", 12.5, Theme.Caption);
            detail.MaxWidth = 130;
            list.Children.Add(RuleParts.Line(Build.Columns("auto,*", 10, picture, Build.Text(choice.Title).Whole()), on ? Symbol.Check.View(12, Theme.Accent) : detail, () => Pick(choice)).Named(choice.Title + (on ? L.Get("Selected") : "")));
        }
        return list;
    }
}

/// <summary>A rule set beside the list: where it is from, how it is kept up to date, how it stands.</summary>
public sealed partial class RuleSetPanel(RulesModel model, RuleSetEditing edit, Action<string> delete) : EditorPanel(() => model.Shut())
{
    private RuleSetDraft? _draft;
    private Part _state = null!;
    private string? _said;

    private void Touch() => model.Touch();

    public override void Fill()
    {
        if (!ReferenceEquals(_draft, edit.Draft)) Lay();
        var status = edit.Name is { } name ? model.AllSets.FirstOrDefault(s => s.Name == name) : null;
        string said = model.Runs && status is not null ? RuleSetText.Line(status) : "";
        if (_said != edit.Name + said)
        {
            _said = edit.Name + said;
            Title(edit.Name ?? L.Get("AddRuleSet"), Build.Text(said, 12, Theme.Caption));
        }
        if (status is not null && model.Runs)
        {
            bool failed = RuleSetText.Failed(status), busy = model.IsUpdating(status.Name);
            string updated = Freshness.CachedDownload(status.Code, status.UpdatedAtMs, Clock.Now) ?? (status.UpdatedAtMs is { } at ? Format.Ago(at, Clock.Now) : ""), next = status.NextUpdateMs is { } then ? Format.Until(then, Clock.Now) : "";
            _state.Show((failed ? RuleSetText.Updated(status, Clock.Now) : "", updated, next, busy, status.Type), () =>
            {
                var form = new SchemaForm(model.Store.Catalog, [], Touch, 84);
                form.Children.Add(new Border { Height = 0 });
                form.Heading(L.Get("UpdateAction"));
                if (failed) form.Children.Add(Build.Wrapping(RuleSetText.Updated(status, Clock.Now), 13, Theme.Danger));
                if (updated.Length > 0) form.Children.Add(Fact(L.Get("LastUpdated"), updated));
                if (status.Type != RuleSetType.Remote) return updated.Length > 0 || failed ? form : null;
                if (next.Length > 0) form.Children.Add(Fact(L.Get("NextCheck"), next));
                var now = new Button { Content = L.Get("UpdateNow"), IsEnabled = !busy };
                now.Click += (_, _) => _ = model.Update(status.Name);
                form.Children.Add(now);
                return form;
            });
        }
        bool saving = model.Saving;
        string? problem = edit.Changed ? edit.Draft.Problem : null;
        if (model.Restored) Bar(new(null, false, false, false, L.Get("Restored")));
        else if (edit.Name is not null && !edit.Changed) Bar(null);
        else Bar(new(edit.Name is null ? L.Get("Add") : L.Get("Save"), edit.Changed && problem is null, edit.Name is not null, saving, saving ? null : edit.Session.Error ?? (edit.Draft["url"].Length + edit.Draft["path"].Length == 0 && edit.Name is null ? null : problem), edit.Session.Error is null ? null : Theme.Danger));
    }

    protected override void Keep() => _ = model.SaveSet();
    protected override void GiveUp() => model.Discard();

    private void Lay()
    {
        var draft = _draft = edit.Draft;
        var form = new SchemaForm(model.Store.Catalog, [], Touch, 84);
        bool writes = model.Writes;
        if (writes || draft.Original is null) Fields(form, draft);
        else foreach (var (label, value) in draft.Facts) form.Children.Add(Fact(label, value));
        form.Children.Add(_state = new());
        if (draft.Original is { } name && writes) form.Children.Add(NodeDialog.Removing(L.Get("DeleteThisRuleSet"), () => delete(name)));
        Put(form);
    }

    private static Grid Fact(string label, string value)
    {
        var fact = Build.Fact(label, value);
        fact.MinHeight = 24;
        return fact;
    }

    private void Fields(SchemaForm form, RuleSetDraft draft)
    {
        void Again()
        {
            Lay();
            Touch();
        }
        if (draft.Original is null) form.Text(L.Get("Name"), draft["name"], "", t => draft["name"] = t);
        var place = new Choice<bool>(L.Get("Source"), [(true, L.Get("RemoteURL")), (false, L.Get("LocalFile"))], draft.IsRemote);
        place.Picked += remote =>
        {
            draft.IsRemote = remote;
            Again();
        };
        form.Row(L.Get("Source"), place);
        if (draft.IsRemote) form.Text(L.Get("Address"), draft["url"], "https://", t => draft["url"] = t);
        else form.Row(L.Get("FileLabel"), SourceDialog.FileBox(this, draft["path"], t =>
        {
            draft["path"] = t;
            Touch();
        }));
        form.Row(L.Get("Format"), SchemaForm.Pick(RuleSetDraft.Formats, draft["format"], f =>
        {
            draft["format"] = f;
            Again();
        }));
        if (draft.HasBehavior)
            form.Row(L.Get("EntryType"), SchemaForm.Pick([("", draft.NeedsBehavior ? L.Get("Choose") : L.Get("Automatic")), .. RuleSetDraft.Behaviors], draft["behavior"], b =>
            {
                draft["behavior"] = b;
                Touch();
            }));
        if (draft.IsRemote) SourceDialog.Downloads(form, model.Store, draft["update_interval"], draft["download_detour"], "", (key, value) => draft[key] = value, Touch);
    }
}
