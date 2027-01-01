using Rivulet.Control;

namespace Rivulet;

/// <summary>A comment above or below rules that stand together, written where it shows.</summary>
/// <param name="Rules">Those it is about, by what they are.</param>
/// <param name="Parts">They stand together only once it is saved.</param>
public sealed record RuleNoting(NoteSide Side, IReadOnlyList<int> Rules, bool Parts, string Was)
{
    /// <summary>The seam it is in: the rule under it, or the number of rules at the end.</summary>
    public int At { get; internal set; }
    public string Text { get; internal set; } = Was;
    public string? Error { get; internal set; }

    public string Written => Text.ReplaceLineEndings("\n").Trim();
    public bool Changed => Written != Was.ReplaceLineEndings("\n").Trim();
}

public sealed partial class RulesModel
{
    /// <summary>The comment being written in the list.</summary>
    public RuleNoting? Noting { get; private set; }

    /// <summary>Whether the comment on this side of a seam can be changed, or one be written there.</summary>
    public bool CanNote(NoteSide side, int at) =>
        Writes && Layout.Around(side == NoteSide.Above ? at : at - 1) is var (first, last) && Rules.Skip(first).Take(last - first + 1).Any(r => r.FileIndex is not null);

    /// <summary>Opens the comment above the rules that begin at `at`, or below those that end before it.</summary>
    public void Note(NoteSide side, int at)
    {
        if (!CanNote(side, at) || Layout.Around(side == NoteSide.Above ? at : at - 1) is not var (first, last)) return;
        var seam = Layout.Over(at);
        Compose(new(side, [.. Layout.Ids.Skip(first).Take(last - first + 1)], false, (side == NoteSide.Above ? seam?.Above : seam?.Below) ?? "") { At = at });
    }

    /// <summary>The first and the last of these, where they are rules of the file next to each other.</summary>
    private (int First, int Last)? Together(IReadOnlyList<RuleOrigin> rules)
    {
        if (!Writes || rules.Count == 0) return null;
        int first = rules.Min(r => r.Index), last = rules.Max(r => r.Index);
        if (last - first != rules.Count - 1 || last >= Rules.Count) return null;
        var places = Rules.Skip(first).Take(rules.Count).Select(r => r.FileIndex).OfType<int>().ToList();
        return places.Count == rules.Count && places[^1] - places[0] == rules.Count - 1 ? (first, last) : null;
    }

    /// <summary>Whether what is above these is theirs: all that stand together, or the first of them asked about alone.</summary>
    public bool IsTitled(IReadOnlyList<RuleOrigin> rules) => Together(rules) is var (first, last) && Layout.Over(first)?.Above is not null && (first == last || Layout.Around(first) == (first, last));

    /// <summary>Whether a comment can be written above these alone, or the one there changed.</summary>
    public bool CanNote(IReadOnlyList<RuleOrigin> rules) => Together(rules) is var (first, last) && (IsTitled(rules) || Layout.Parts(first, last));

    /// <summary>One comment for these rules, which stand together from then on. Above what has one already, that one is changed.</summary>
    public void Note(IReadOnlyList<RuleOrigin> rules)
    {
        if (!CanNote(rules) || Together(rules) is not var (first, last)) return;
        if (IsTitled(rules) || Layout.Around(first) == (first, last))
        {
            Note(NoteSide.Above, first);
            return;
        }
        Compose(new(NoteSide.Above, [.. Layout.Ids.Skip(first).Take(last - first + 1)], true, "") { At = first });
    }

    private void Compose(RuleNoting note)
    {
        if (Noting is { } now && now.At == note.At && now.Side == note.Side) return;
        Leave(() =>
        {
            Noting = note;
            Raise();
            if (note.Parts) Check(note);
        });
    }

    /// <summary>The file may have more between them than the list shows: said before anything is written.</summary>
    private async void Check(RuleNoting note)
    {
        try
        {
            await new EditDesk(store).Plan(Change(note, L.Get("Comment")), Life.Always);
        }
        catch (Exception e) when (EditDesk.Expected(e))
        {
            if (!ReferenceEquals(Noting, note) || Saving || ConfigIssue.AboutComment(e) is not { } reason) return;
            note.Error = reason;
            Raise();
        }
    }

    /// <summary>The comment written around its rules, wherever they are by now.</summary>
    private Edit Change(RuleNoting note, string text)
    {
        var rules = note.Rules.Select(Layout.Find).OfType<int>().Select(i => Rules[i]).ToList();
        return new(L.Get("EditRuleComment"), view =>
        {
            var now = RuleOrigin.List(view);
            var places = rules.Select(r => Again(now, r)?.FileIndex).ToList();
            return places.Count == 0 || places.TrueForAll(p => p is null) ? null : RuleChange.Note(text, note.Side, places.Min()!.Value, places.Max()!.Value, note.Parts);
        });
    }

    public void Write(string text)
    {
        if (Noting is not { } note || note.Text == text) return;
        (note.Text, note.Error) = (text, null);
        Raise();
    }

    public void DiscardNote()
    {
        if (Saving) return;
        Noting = null;
        Raise();
    }

    /// <summary>It is left without a word when nothing was changed in it, and asks otherwise.</summary>
    public void LeaveNote()
    {
        if (Noting is null || Saving || _next is not null) return;
        if (Noting.Changed) Leave(Raise); else DiscardNote();
    }

    public async Task<bool> SaveNote()
    {
        if (Noting is not { } note || Saving) return false;
        if (!note.Changed)
        {
            DiscardNote();
            return true;
        }
        Saving = true;
        note.Error = null;
        Raise();
        try
        {
            var desk = new EditDesk(store);
            var edit = Change(note, note.Written);
            if (desk.IsManaged)
            {
                string consequence = "";
                if ((note.Error = await Tried(async () => consequence = await desk.Consequence(edit))) is not null || !await Owning(consequence)) return false;
            }
            if ((note.Error = await desk.Apply(edit, Life.Always, store.Config?.File.Path)) is not null) return false;
            Noting = null;
            SayWritten(note.Was.Length == 0 ? L.Get("CommentAdded") : note.Written.Length == 0 ? L.Get("CommentRemoved") : L.Get("Saved"));
            return true;
        }
        finally
        {
            Saving = false;
            Rebuild();
            // What shows beside the list may be the very rule it was about.
            Settle();
            Raise();
        }
    }

    /// <summary>The comment goes with its rules, or with them when they are gone.</summary>
    private void SettleNote()
    {
        if (Noting is not { } note) return;
        var now = note.Rules.Select(Layout.Find).OfType<int>().ToList();
        if (now.Count > 0) note.At = note.Side == NoteSide.Above ? now.Min() : now.Max() + 1;
        else if (!Saving) Noting = null;
    }
}
