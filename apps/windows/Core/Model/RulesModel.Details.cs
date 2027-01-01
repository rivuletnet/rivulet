using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>A rule in the panel beside the list: looked at, changed there, or put together anew.</summary>
public sealed class RuleEditing
{
    /// <summary>The rule as the list has it; null for a new one.</summary>
    public RuleOrigin? Of { get; internal set; }
    /// <summary>What it goes by whatever becomes of it, see <see cref="RuleLayout"/>.</summary>
    internal int Id { get; set; } = -1;
    /// <summary>The place of a new one.</summary>
    public int At { get; internal set; }
    public required RuleDraft Draft { get; set; }
    /// <summary>What <see cref="Draft"/> began as.</summary>
    public required RuleDraft Original { get; set; }
    public EditSession Session { get; internal set; } = null!;
    /// <summary>What a new rule is put together from.</summary>
    public RuleAdding? Adding { get; internal set; }
    /// <summary>Somebody else changed the rule while it was changed here.</summary>
    public bool Stale { get; internal set; }
    internal string? Refused { get; set; }

    public bool IsNew => Of is null;
    public string? Error => Refused ?? Session.Error;
    /// <summary>In a new one a condition that says nothing yet is nothing to lose.</summary>
    public bool Changed => Adding is null ? !Draft.Same(Original) : Adding.Typed.Length > 0 || !Draft.Filled().Same(Original);
}

/// <summary>A rule set in the panel beside the list.</summary>
public sealed class RuleSetEditing
{
    public required RuleSetDraft Draft { get; set; }
    public EditSession Session { get; internal set; } = null!;
    public string? Name => Draft.Original;
    public bool Changed => Draft.Edit is not null;
}

/// <summary>Something that was done, and the way back from it.</summary>
/// <param name="Act">What the way back is called.</param>
/// <param name="Back">Goes back; what stood in the way in words, or null.</param>
public sealed record RuleDone(string Text, string Act, Func<Task<string?>> Back);

// Opening a rule changes nothing; what is changed in the panel waits for 保存, and nothing
// leaves it unsaved without asking.
public sealed partial class RulesModel
{
    private static readonly string Meanwhile = L.Get("ThereWereSubsequentChanges");

    private int _restored, _recent;
    private Action? _next;

    public RuleEditing? Editing { get; private set; }
    public RuleSetEditing? SetEditing { get; private set; }
    /// <summary>A change is on its way into the configuration.</summary>
    public bool Saving { get; private set; }
    /// <summary>The changes were given up a moment ago.</summary>
    public bool Restored { get; private set; }
    /// <summary>The latest connections that went by the rule that shows; null until they are read.</summary>
    public IReadOnlyList<FlowRow>? Recent { get; private set; }
    /// <summary>The last thing done here that can still be taken back.</summary>
    public RuleDone? Last { get; private set; }

    /// <summary>Something was done: to be said, with the way back.</summary>
    public event Action<RuleDone>? Did;
    /// <summary>Something is changed and not saved, and what was asked for waits for the answer: <see cref="Stay"/>, <see cref="GiveUp"/> or <see cref="Keep"/>.</summary>
    public event Action? Asking;
    /// <summary>Asks before a provider's configuration becomes the user's own; it is given what that means.</summary>
    public Func<string, Task<bool>> Owning { get; set; } = _ => Task.FromResult(false);
    /// <summary>Asks before a rule takes every connection that reaches it.</summary>
    public Func<Task<bool>> TakingAll { get; set; } = () => Task.FromResult(true);

    // Opening and leaving

    public bool Unsaved => Editing?.Changed == true || SetEditing?.Changed == true || Noting?.Changed == true;

    /// <summary>Whether the panel, or a comment, would lose something with the page.</summary>
    public bool Holds => Unsaved || Saving;

    /// <summary>Goes on with `next`, after asking when something is changed.</summary>
    public void Leave(Action next)
    {
        if (Saving || _next is not null)
        {
            Raise();
            return;
        }
        if (Unsaved)
        {
            _next = next;
            Raise();
            Asking?.Invoke();
            return;
        }
        Noting = null;
        next();
    }

    /// <summary>What is not saved yet, as the question before leaving it.</summary>
    public string Question
    {
        get
        {
            static string Of(string key, string? name = null) => Words.Text(TextTable.Message, key, name is null ? null : new Dictionary<string, string> { ["name"] = name });
            if (Noting is { Changed: true } note) return Of(note.Was.Length == 0 ? "rule.new_note_prompt" : "rule.note_prompt");
            if (SetEditing is { Changed: true } set) return set.Name is { } name ? Of("rule.changed", name) : Of("rule.set_prompt");
            return Editing?.Of is { } rule ? Of("rule.changed", RuleText.Title(rule.Rule)) : Of("rule.rule_prompt");
        }
    }

    /// <summary>Whether what is changed can be saved as it is.</summary>
    public bool Keepable => Noting is { Changed: true } || SetEditing is { Changed: true } set && set.Draft.Problem is null || Editing is { } e && Savable(e);

    public void Stay()
    {
        _next = null;
        Raise();
    }

    public void GiveUp()
    {
        var next = _next;
        _next = null;
        Noting = null;
        if (SetEditing is { Changed: true } set) set.Draft = SetDraft(set.Name)!;
        if (Editing is { Changed: true } e)
        {
            if (e.IsNew) Editing = null; else Reset(e);
        }
        if (next is null) Raise(); else next();
    }

    /// <summary>Saves what is changed, then goes on; stays where that fails.</summary>
    public async Task Keep()
    {
        var next = _next;
        bool done = Noting is { Changed: true } ? await SaveNote() : SetEditing is { Changed: true } ? await SaveSet() : await Save(Usual);
        _next = null;
        if (done) next?.Invoke();
        Raise();
    }

    /// <summary>Shows a rule in place of what shows now.</summary>
    public void Show(int index)
    {
        if (Editing?.Of?.Index == index) return;
        Leave(() => Present(index));
    }

    public void ShowSet(string? name)
    {
        if (SetEditing is { } now && now.Name == name) return;
        Leave(() =>
        {
            Dismiss(false);
            if (SetDraft(name) is { } draft)
            {
                var set = new RuleSetEditing { Draft = draft };
                set.Session = Session(() => set.Draft.Edit, () => set.Draft.Problem, false);
                SetEditing = set;
            }
            Raise();
        });
    }

    private RuleSetDraft? SetDraft(string? name) => name is null ? RuleSetDraft.New(store) : RuleSetDraft.Of(store, name);

    /// <param name="then">Done once nothing shows any more.</param>
    public void Shut(Action? then = null) => Leave(() =>
    {
        Dismiss();
        then?.Invoke();
    });

    private void Dismiss(bool raise = true)
    {
        (Editing, SetEditing, Noting, Recent) = (null, null, null, null);
        _recent++;
        if (raise) Raise();
    }

    private RuleDraft Drafted(RuleOrigin rule) => new(rule.Rule) { Comment = Layout.Comment(rule.Index) ?? "" };

    private EditSession Session(Func<Edit?> edit, Func<string?> problem, bool routes)
    {
        var session = new EditSession(new(store), edit, problem, routes);
        session.Changed += Raise;
        return session;
    }

    private void Present(int index)
    {
        Dismiss(false);
        if (index >= 0 && index < Rules.Count) Begin(new() { Of = Rules[index], At = index, Draft = Drafted(Rules[index]), Original = Drafted(Rules[index]) });
        ReadRecent();
        Raise();
    }

    private void Point(RuleEditing e, RuleOrigin rule) => (e.Of, e.At, e.Id) = (rule, rule.Index, Layout.Ids[rule.Index]);

    /// <summary>The rule that shows, after it was changed in its place.</summary>
    private RuleOrigin? Again(RuleEditing e) => Layout.Find(e.Id) is { } at ? Rules[at] : null;

    private void Begin(RuleEditing e)
    {
        if (e.Of is { } rule) Point(e, rule);
        // A temporary rule is changed in the modification that put it there: there is nothing to ask the kernel yet.
        e.Session = Session(() => e.Of?.Overlay is null && (e.IsNew ? Complete(e) : e.Changed) ? Change(e) : null, () => Problem(e), true);
        Editing = e;
    }

    private Edit Change(RuleEditing e) => e.Of is { } rule ? Replace(rule, e.Draft.Rule, e.Draft.CommentAfter(e.Original)) : Add(e.At, e.Draft.Rule, e.Draft.Comment, e.Adding?.Under == true, e.Adding?.Follows == false);

    // Changing

    /// <summary>How a change is saved unless something else is chosen: for good, where the file can have it.</summary>
    public Life Usual => Lasting(Editing) ? Life.Always : Life.Hour;

    /// <summary>Whether the change can go into the file.</summary>
    public bool Lasting(RuleEditing? e) => Writes && (e?.Of is not { } rule || rule.FileIndex is not null || rule.Overlay is not null);

    /// <summary>Whether the change can be made for a while: what is written of a rule is only in the file, and nothing runs by a configuration that is not in use.</summary>
    public bool Passing(RuleEditing e) => Runs && e.Of?.Overlay is null && (e.IsNew || !JsonElement.DeepEquals(e.Draft.Rule, e.Original.Rule));

    public string? Problem(RuleEditing e) => e.Stale ? Again(e) is null ? L.Get("ThisRuleNoLongerExists") : L.Get("ThisRuleWasEditedElsewhere") : e.Draft.Problem(Names(e.Of));

    /// <summary>Whether what is chosen or typed for a new rule makes conditions.</summary>
    private static bool Complete(RuleEditing e) => e.Draft.Rows.Count > 0 && e.Draft.Rows.TrueForAll(r => r.Values.Count > 0);

    public bool Savable(RuleEditing e) => (e.IsNew ? Complete(e) : e.Changed) && !Saving && Problem(e) is null;

    /// <summary>The panel changed something.</summary>
    public void Touch()
    {
        (Restored, _restored) = (false, _restored + 1);
        if (Noting is { Changed: false }) Noting = null;
        if (Editing is { } e)
        {
            e.Refused = null;
            e.Session.Touch();
        }
        else SetEditing?.Session.Touch();
        Raise();
    }

    private void Reset(RuleEditing e)
    {
        (e.Draft, e.Refused) = (e.Original.Copy(), null);
        if (e.Stale && Again(e) is { } now)
        {
            Point(e, now);
            (e.Draft, e.Original) = (Drafted(now), Drafted(now));
        }
        else if (e.Stale) Dismiss(false);
        e.Stale = false;
        e.Session.Touch();
    }

    /// <summary>Back to what there is, which goes on showing. A new one is given up.</summary>
    public async void Discard()
    {
        if (Saving) return;
        if (SetEditing is { } set)
        {
            if (set.Name is null) SetEditing = null;
            else
            {
                set.Draft = SetDraft(set.Name)!;
                set.Session.Touch();
            }
        }
        else if (Editing is { IsNew: true }) Editing = null;
        else if (Editing is { } e) Reset(e);
        bool stays = Editing is not null || SetEditing is not null;
        int restored = ++_restored;
        Restored = stays;
        Raise();
        await Task.Delay(1300);
        if (restored != _restored || !Restored) return;
        Restored = false;
        Raise();
    }

    private async Task<bool> Finish(EditSession session)
    {
        if (await session.Save()) return true;
        if (session.Question is not { } question) return false;
        if (await Owning(question)) return await session.Agree();
        session.Decline();
        return false;
    }

    /// <summary>Saves the rule that shows, for good or for a while; it goes on showing.</summary>
    public async Task<bool> Save(Life life)
    {
        if (Editing is not { } e || !Savable(e)) return false;
        if (RuleText.TakesAll(e.Draft.Rule) && !(e.Of is { } was && RuleText.TakesAll(was.Rule)) && !await TakingAll()) return false;
        Saving = true;
        Raise();
        try
        {
            var (written, kept) = (e.Draft.Rule, e.Draft.Copy());
            string done = e.IsNew ? L.Get("Added") : L.Get("Saved");
            if (e.Of?.Overlay is { } overlay)
            {
                if (await SaveIn(e, overlay) is not { } made) return false;
                Say(made);
            }
            else
            {
                var before = Overlays;
                if (e.Session.Life != life) e.Session.Life = life;
                if (!await Finish(e.Session)) return false;
                if (life == Life.Always) SayWritten(done);
                else if (store.Config?.Overlays.FirstOrDefault(o => !before.Contains(o.Id)) is { } added) Say(new(done, L.Get("Undo"), () => End(added)));
            }
            Rebuild();
            if (Rules.Where(r => JsonElement.DeepEquals(r.Rule, written)).MinBy(r => Math.Abs(r.Index - e.At)) is not { } now) Dismiss(false);
            else if (e.IsNew) Present(now.Index);
            else
            {
                // The rows that show stay the same rows.
                Point(e, now);
                if (e.Draft.Lasts == kept.Lasts) e.Draft.Lasts = null;
                kept.Lasts = null;
                // What was typed meanwhile is not saved yet.
                e.Original = kept;
            }
            return true;
        }
        finally
        {
            Saving = false;
            Raise();
        }
    }

    public async Task<bool> SaveSet()
    {
        if (SetEditing is not { Changed: true } set || Saving) return false;
        (Saving, string name, bool added) = (true, set.Draft["name"], set.Name is null);
        Raise();
        try
        {
            if (!await Finish(set.Session)) return false;
            SayWritten(added ? L.Get("Added") : L.Get("Saved"));
            Load();
            if (SetDraft(name) is { } now) set.Draft = now; else SetEditing = null;
            return true;
        }
        finally
        {
            Saving = false;
            Raise();
        }
    }

    /// <summary>The configuration changed: what shows goes with its rule. One that was changed as well is only shown anew when nothing would be lost by it.</summary>
    /// <param name="ours">It was taken back here: what is being changed goes on from what the rule is now.</param>
    private void Settle(bool ours = false)
    {
        SettleNote();
        if (Saving) return;
        if (SetEditing is { Changed: false, Name: { } name } set)
        {
            if (SetDraft(name) is { } now) set.Draft = now; else SetEditing = null;
        }
        if (Editing is not { } e) return;
        if (e.Of is not { } was)
        {
            // It keeps its place in front of the same rule.
            e.At = Math.Min(e.At, Rules.Count);
            return;
        }
        var same = Rules.Where(r => JsonElement.DeepEquals(r.Rule, was.Rule)).MinBy(r => Math.Abs(r.Index - was.Index));
        bool dirty = e.Changed;
        if (ours && dirty && (same ?? Again(e)) is { } back && Drafted(back) is var fresh && !fresh.Same(e.Original))
        {
            (e.Draft, e.Original) = (e.Draft.Onto(e.Original, fresh), fresh);
            Point(e, back);
            e.Session.Touch();
            return;
        }
        if ((same ?? (dirty ? null : Again(e))) is not { } there)
        {
            if (dirty) e.Stale = true; else Dismiss(false);
            return;
        }
        Point(e, there);
        if (dirty) return;
        var draft = Drafted(there);
        if (same is null || draft.Comment != e.Original.Comment) (e.Draft, e.Original) = (draft, Drafted(there));
    }

    // Taking back

    private void Say(RuleDone done)
    {
        Last = done;
        Did?.Invoke(done);
    }

    /// <summary>Says that the file was changed, with the way back to every byte it had.</summary>
    /// <param name="then">What to do once it has them again.</param>
    private void SayWritten(string text, Func<Task<string?>>? then = null)
    {
        if (store.Written is not { } written)
        {
            Last = null;
            Did?.Invoke(new(text, "", () => Task.FromResult<string?>(null)));
            return;
        }
        Say(new(written.Tell(text), L.Get("Undo"), async () => await new EditDesk(store).TakeBack(written) is { } wrong ? wrong : then is null ? null : await then()));
    }

    /// <summary>Takes the last thing back.</summary>
    public Task Undo() => Last is { } done ? Undo(done) : Task.CompletedTask;

    public async Task Undo(RuleDone done)
    {
        if (ReferenceEquals(_undone, done)) return;
        _undone = done;
        // It is a change on its way like any other: what is asked for meanwhile waits for it.
        while (Saving) await Task.Delay(20);
        if (ReferenceEquals(Last, done)) Last = null;
        store.SetError(null);
        Saving = true;
        Raise();
        try
        {
            if (await done.Back() is { } wrong) store.SetError(L.F("CouldNot", done.Act, wrong));
        }
        finally
        {
            Saving = false;
            Rebuild();
            Settle(ours: true);
            Raise();
        }
    }

    /// <summary>What was taken back last: pressed twice it is asked for once.</summary>
    private RuleDone? _undone;

    // Done at once

    private HashSet<ulong> Overlays => [.. (store.Config?.Overlays ?? []).Select(o => o.Id)];

    /// <summary>Writes a change into the file, after asking where that makes a provider's configuration the user's own.</summary>
    private async Task<bool> Write(Edit edit, string done)
    {
        if (Saving) return false;
        Saving = true;
        try
        {
            var desk = new EditDesk(store);
            if (desk.IsManaged)
            {
                string consequence = "";
                if (!await store.Perform(L.F("OperationFailed", edit.Note), async () => consequence = await desk.Consequence(edit)) || !await Owning(consequence)) return false;
            }
            if (!await desk.Run(edit)) return false;
            SayWritten(done);
            return true;
        }
        finally
        {
            Saving = false;
            Rebuild();
            Settle();
            Raise();
        }
    }

    public Task<bool> Turn(RuleOrigin rule, bool on) => Write(Disable(rule, !on), on ? L.Get("EnabledState") : L.Get("Disabled"));

    /// <summary>Whether a rule can be moved, turned off or deleted for good: the file has it.</summary>
    public bool Owns(RuleOrigin rule) => Writes && rule.FileIndex is not null;

    /// <summary>Deletes a rule from the file, or leaves it out for an hour.</summary>
    public async Task<bool> Delete(RuleOrigin rule, bool forGood)
    {
        if (forGood) return await Write(Remove(rule), L.Get("Deleted"));
        var before = Overlays;
        if (!await new EditDesk(store).Run(Remove(rule), Life.Hour)) return false;
        if (store.Config?.Overlays.FirstOrDefault(o => !before.Contains(o.Id)) is { } added) Say(new(L.Get("TemporarilyRemoved"), L.Get("Undo"), () => End(added)));
        return true;
    }

    /// <summary>A rule set was deleted from the file.</summary>
    public void SetDeleted()
    {
        SayWritten(L.Get("Deleted"));
        Load();
    }

    /// <summary>Whether a rule can be dragged now: another one is still on its way, or a comment is being written.</summary>
    public bool CanMove(RuleOrigin rule) => _moving is null && !Saving && !IsFiltered && Noting?.Changed != true && Owns(rule);

    /// <summary>Moves a rule in the list, into the file. The list shows it there at once.</summary>
    public async Task Move(int from, RuleLayout.Place to)
    {
        if (from < 0 || from >= Rules.Count || !CanMove(Rules[from])) return;
        var rule = Rules[from];
        Noting = null;
        if (new EditDesk(store).IsManaged)
        {
            await Write(Move(rule, to), L.F("MovedToPosition", to.At + 1));
            return;
        }
        _moving = store.Config;
        Layout = Layout.Moving(from, to);
        var rules = Rules.Where(r => r.Index != from).ToList();
        rules.Insert(Math.Min(to.At, rules.Count), rule);
        Rules = [.. rules.Select((r, i) => r with { Index = i })];
        if (Editing?.Of is { } shown && rules.FindIndex(r => ReferenceEquals(r, shown) || r == shown) is >= 0 and var at) (Editing.Of, Editing.At) = (Rules[at], at);
        Raise();
        bool done = await new EditDesk(store).Run(Move(rule, to));
        _moving = null;
        // Where it was not moved after all, the list goes back to what there is.
        if (!done) _read = null;
        Rebuild();
        if (done) SayWritten(L.F("MovedToPosition", to.At + 1));
    }

    // Temporary rules

    /// <summary>Takes a temporary change back; what stood in the way, or null.</summary>
    private async Task<string?> End(Overlay overlay) => await Tried(() => store.Connection.Call(Methods.OverlayRemove, new RemoveOverlay { Id = overlay.Id, Actor = KernelStore.Actor }));

    /// <summary>Takes a temporary rule back, and can put it there again for as long as it had left.</summary>
    public async Task End(RuleOrigin rule)
    {
        if (rule.Overlay is not { } overlay) return;
        if (await End(overlay) is { } wrong) store.SetError(L.F("UndoFailure", wrong));
        else Say(new(L.Get("TemporaryRuleUndone"), L.Get("Recover"), () => Put(overlay, overlay.Ops.GetRawText(), overlay.ExpiresAtMs)));
        Rebuild();
    }

    /// <summary>Whether a temporary rule can go into the file as it is.</summary>
    public bool CanKeep(RuleOrigin rule) => rule.Overlay is { } overlay && new Rerouting(store).Keeping(overlay) is not null;

    private async Task<string?> Tried(Func<Task> body)
    {
        try
        {
            await body();
            return null;
        }
        catch (Exception e) when (EditDesk.Expected(e))
        {
            return ReasonText.Of(e);
        }
        finally
        {
            await store.LoadConfig();
            await store.LoadState();
        }
    }

    private Task<string?> Put(Overlay like, string ops, ulong? until) => until is { } end && end <= Clock.Now ? Task.FromResult<string?>(L.Get("AlreadyExpired")) : Tried(() => Add(like, ops, until));

    private Task Add(Overlay like, string ops, ulong? until) => store.Connection.Call(Methods.OverlayAdd, new NewOverlay
    {
        Actor = KernelStore.Actor, ConnectionPolicy = ConnectionPolicy.Disconnect, ExpiresInMs = until is { } end ? end - Math.Min(end, Clock.Now) : null, Note = like.Note, Patch = ops,
    });

    /// <summary>Another modification in the place of one. The rule must not be there twice, so the old one goes first; it returns when the new one cannot be.</summary>
    private Task<string?> Swap(Overlay old, string ops, ulong? until) => Tried(async () =>
    {
        await store.Connection.Call(Methods.OverlayRemove, new RemoveOverlay { Id = old.Id, Actor = KernelStore.Actor });
        try
        {
            await Add(old, ops, until);
        }
        catch (Exception e) when (EditDesk.Expected(e))
        {
            await Add(old, old.Ops.GetRawText(), old.ExpiresAtMs);
            throw;
        }
    });

    /// <summary>A temporary rule is changed where it is, in the modification that put it there. Null when that failed.</summary>
    private async Task<RuleDone?> SaveIn(RuleEditing e, Overlay overlay)
    {
        var rule = e.Draft.Rule;
        if (e.Draft.Lasts == Life.Always)
        {
            if (new Rerouting(store).Keeping(overlay, rule) is not { } edit)
            {
                e.Refused = L.Get("NoPositionForItInTheConfiguration");
                return null;
            }
            var desk = new EditDesk(store);
            if (desk.IsManaged)
            {
                string consequence = "";
                if (await Tried(async () => consequence = await desk.Consequence(edit)) is { } unknown) e.Refused = unknown;
                if (e.Refused is not null || !await Owning(consequence)) return null;
            }
            if ((e.Refused = await desk.Apply(edit, Life.Always, store.Config?.File.Path, overlay)) is not null) return null;
            var written = store.Written;
            return new(written?.Tell(L.Get("WrittenToConfiguration")) ?? L.Get("WrittenToConfiguration"), L.Get("Undo"), async () => written is null ? Meanwhile : await desk.TakeBack(written) ?? await Put(overlay, overlay.Ops.GetRawText(), overlay.ExpiresAtMs));
        }
        var old = e.Of!.Rule;
        var ops = new JsonArray([.. overlay.Ops.EnumerateArray().Select(op =>
        {
            var o = JsonNode.Parse(op.GetRawText())!;
            if (DeviceShape.Get(op, "value") is { } value && JsonElement.DeepEquals(value, old)) o["value"] = JsonNode.Parse(rule.GetRawText());
            return o;
        })]);
        if ((e.Refused = await Swap(overlay, ops.ToJsonString(), e.Draft.Lasts?.Ms() is { } lasts ? Clock.Now + lasts : overlay.ExpiresAtMs)) is not null) return null;
        return new(L.Get("Saved"), L.Get("Undo"), () => RuleOrigin.List(store.Config!).FirstOrDefault(r => r.Overlay is not null && JsonElement.DeepEquals(r.Rule, rule))?.Overlay is { } now
            ? Swap(now, overlay.Ops.GetRawText(), overlay.ExpiresAtMs) : Task.FromResult<string?>(Meanwhile));
    }

    // Connections

    /// <summary>Whether a connection went by a rule: by its name, which holds over changes of the configuration, or by its number in this one.</summary>
    private bool Took(FlowRow row, RuleOrigin rule) => RuleText.Name(rule.Rule) is { } name ? row.Flow.Route.Reason.Contains($"({name})", StringComparison.Ordinal)
        : row.Flow.Generation == store.Generation && Flows.RuleIndex(row.Flow.Route.Reason) == rule.Index;

    /// <summary>The latest connections of all kinds, the last first.</summary>
    private async Task<List<FlowRow>> ReadFlows()
    {
        var pages = await Task.WhenAll(new[] { FlowScope.Active, FlowScope.Closed, FlowScope.Rejected }.Select(scope => store.ReadFlows(new() { Limit = 500, Scope = scope })));
        return _flows = [.. pages.OfType<FlowList>().SelectMany(p => p.Flows).Select(FlowRow.Of).OrderByDescending(r => r.Flow.EndedMs ?? r.Flow.StartedMs)];
    }

    // As they were last read: what a rule caught shows with the rest of it, not after.
    private List<FlowRow>? _flows;

    /// <summary>The latest connections by the rule that shows, each host once.</summary>
    private async void ReadRecent()
    {
        int asked = ++_recent;
        IReadOnlyList<FlowRow> By(RuleOrigin rule, List<FlowRow> rows) => [.. rows.Where(r => Took(r, rule)).DistinctBy(r => r.Host).Take(5)];
        Recent = Editing?.Of is { } shown && _flows is { } known ? By(shown, known) : null;
        if (!Runs || !store.Status.IsOpen || Editing?.Of is null) return;
        // Many clicked through in a row ask once.
        await Task.Delay(120);
        if (asked != _recent) return;
        var rows = await ReadFlows();
        if (asked != _recent || Editing?.Of is not { } rule) return;
        Recent = By(rule, rows);
        Raise();
    }
}
