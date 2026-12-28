using Rivulet.Control;

namespace Rivulet;

/// <summary>Above the rules that stand together, or below them.</summary>
public enum NoteSide { Above, Below }

/// <summary>
/// The rules as their author wrote them: which stand together, what is above and below those,
/// and what is beside one alone. The kernel says where a block begins.
/// </summary>
public sealed class RuleLayout
{
    /// <summary>What lies between two rules that do not stand together: the comment below the upper ones, the space, and the comment above the lower ones.</summary>
    /// <param name="At">The rule under it, or the number of rules at the end.</param>
    public sealed record Seam(int At, string? Below = null, bool Spaced = false, string? Above = null);

    /// <summary>A line that stays the same one while rules move, come and go: a rule, by its place, or what is between two.</summary>
    public sealed record Line(string Key, int? Rule, Seam? Seam = null);

    /// <summary>Where a rule is put: its place among the others, and whether it joins the rules above that place or the ones under it. Between two blocks these are different places.</summary>
    public readonly record struct Place(int At, bool Under);

    /// <param name="Id">Stays with it.</param>
    /// <param name="Rules">By what they are and not by their place.</param>
    private sealed record Block(int Id, string? Above, string? Below, bool Spaced, List<int> Rules);

    private readonly List<Block> _blocks;
    private readonly Dictionary<int, RuleComment> _comments;

    public IReadOnlyList<Line> Lines { get; }
    /// <summary>What each rule is, whatever its place.</summary>
    public IReadOnlyList<int> Ids { get; }

    public RuleLayout() : this([], [], [], null)
    {
    }

    public RuleLayout(int count, IReadOnlyList<RuleBlock> blocks, IReadOnlyList<RuleComment> comments) : this([.. Enumerable.Range(0, count)], blocks, comments, null)
    {
    }

    /// <param name="old">What was there before: what is still there stays the same.</param>
    public RuleLayout(IReadOnlyList<int> ids, IReadOnlyList<RuleBlock> blocks, IReadOnlyList<RuleComment> comments, RuleLayout? old)
    {
        Ids = ids;
        _comments = comments.Where(c => c.Index < (ulong)ids.Count).GroupBy(c => ids[(int)c.Index]).ToDictionary(g => g.Key, g => g.First());
        var starts = blocks.Where(b => b.First < (ulong)ids.Count).ToList();
        if (starts.Count == 0 || starts[0].First != 0) starts.Insert(0, new() { First = 0 });
        // A block is the one it shares most rules with.
        List<Block> free = [.. old?._blocks ?? []];
        int next = free.Select(b => b.Id).DefaultIfEmpty(-1).Max() + 1;
        _blocks = [];
        for (int n = 0; n < starts.Count; n++)
        {
            int first = (int)starts[n].First, end = n + 1 < starts.Count ? Math.Max(first, (int)starts[n + 1].First) : ids.Count;
            List<int> rules = [.. ids.Skip(first).Take(end - first)];
            var own = rules.ToHashSet();
            var best = free.MaxBy(b => b.Rules.Count(own.Contains));
            int id = best is not null && best.Rules.Exists(own.Contains) ? best.Id : next++;
            if (id == best?.Id) free.Remove(best);
            _blocks.Add(new(id, Some(starts[n].Above), Some(starts[n].Below), starts[n].Spaced == true, rules));
        }
        Lines = Arrange();
    }

    private RuleLayout(List<int> ids, List<Block> blocks, Dictionary<int, RuleComment> comments)
    {
        (Ids, _blocks, _comments) = (ids, blocks, comments);
        Lines = Arrange();
    }

    private static string? Some(string? text) => string.IsNullOrWhiteSpace(text) ? null : text;

    private List<Line> Arrange()
    {
        var lines = new List<Line>();
        int i = 0;
        string? below = null;
        foreach (var block in _blocks)
        {
            if (below is not null || block.Above is not null || block.Spaced && i > 0) lines.Add(new($"seam {block.Id}", null, new(i, below, i > 0 && block.Spaced, block.Above)));
            foreach (int rule in block.Rules) lines.Add(new($"rule {rule}", i++));
            below = block.Below;
        }
        if (below is not null) lines.Add(new("seam end", null, new(i, below)));
        return lines;
    }

    /// <summary>What the line of the rule in a place goes by.</summary>
    public string? Key(int rule) => rule >= 0 && rule < Ids.Count ? $"rule {Ids[rule]}" : null;

    /// <summary>Where the rule that goes by an id is; null when it is gone.</summary>
    public int? Find(int id)
    {
        for (int i = 0; i < Ids.Count; i++) if (Ids[i] == id) return i;
        return null;
    }

    /// <summary>A comment in one line, as the list has room for.</summary>
    public static string? OneLine(string? text) =>
        string.Join(' ', (text ?? "").Split('\n', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)) is { Length: > 0 } line ? line : null;

    /// <summary>A comment in pieces: what a pair of backticks is around is code, and loses them. Nothing else of Markdown is read.</summary>
    public static IReadOnlyList<(string Text, bool Code)> Pieces(string text)
    {
        List<(string Text, bool Code)> pieces = [];
        // How far it is told apart, and from where on it is looked for.
        int told = 0, from = 0;
        while (text.IndexOf('`', from) is >= 0 and var open && text.IndexOf('`', open + 1) is >= 0 and var close)
        {
            from = close + 1;
            if (string.IsNullOrWhiteSpace(text[(open + 1)..close])) continue;
            if (open > told) pieces.Add((text[told..open], false));
            pieces.Add((text[(open + 1)..close], true));
            told = from;
        }
        if (told < text.Length) pieces.Add((text[told..], false));
        return pieces;
    }

    /// <summary>A comment as it is read, without the marks of its code.</summary>
    public static string Read(string? text) => string.Concat(Pieces(text ?? "").Select(p => p.Text));

    /// <summary>All that is written of a rule alone, to be changed with it.</summary>
    public string? Comment(int rule) => rule < Ids.Count ? _comments.GetValueOrDefault(Ids[rule])?.Text : null;

    /// <summary>The part of it no other line of the list shows.</summary>
    public string? Beside(int rule) => rule < Ids.Count ? _comments.GetValueOrDefault(Ids[rule])?.Beside : null;

    /// <summary>What lies over the rule in a place.</summary>
    public Seam? Over(int rule) => Lines.FirstOrDefault(l => l.Seam?.At == rule)?.Seam;

    /// <summary>The first and the last of the rules that stand together with one.</summary>
    public (int First, int Last)? Around(int rule)
    {
        int first = 0;
        foreach (var block in _blocks)
        {
            if (rule >= first && rule < first + block.Rules.Count) return (first, first + block.Rules.Count - 1);
            first += block.Rules.Count;
        }
        return null;
    }

    /// <summary>
    /// Whether these can stand apart under a comment of their own: no other rule would lose what
    /// is written above or below it, and nothing is written between them.
    /// </summary>
    public bool Parts(int from, int to)
    {
        int next = 0;
        foreach (var block in _blocks)
        {
            int first = next, last = next + block.Rules.Count - 1;
            next = last + 1;
            if (last < from || first > to) continue;
            if (block.Above is not null && (last > to || first > from)) return false;
            if (block.Below is not null && (first < from || last < to)) return false;
        }
        return true;
    }

    // Moving

    /// <summary>Where a rule goes that is dropped so that its line is in place `at` of the lines; null when that is where it is.</summary>
    /// <param name="at">Its place among <see cref="Lines"/> once it is there.</param>
    public Place? Dropped(int rule, int at)
    {
        var others = Lines.Where(l => l.Rule != rule).ToList();
        at = Math.Clamp(at, 0, others.Count);
        var over = at > 0 ? others[at - 1] : null;
        var under = at < others.Count ? others[at] : null;
        int Rest(int i) => i > rule ? i - 1 : i;
        Place place;
        if (over?.Rule is { } above) place = new(Rest(above) + 1, true);
        else if (under?.Rule is { } next) place = new(Rest(next), false);
        else if (over is null && rule > 0) place = new(0, false);
        else if (over?.Seam is { } seam && seam.At == Ids.Count && rule != Ids.Count - 1) place = new(Ids.Count - 1, true);
        // Within its own two seams, where it is alone.
        else return null;
        if (place.At != rule || Around(rule) is not var (first, last)) return place;
        return (place.Under ? rule > first : rule < last) ? null : place;
    }

    /// <summary>One step up or down: past the rule there, or out of its block into the next.</summary>
    public Place? Step(int rule, int by)
    {
        if (Around(rule) is not var (first, last)) return null;
        if (by < 0) return rule > first ? new(rule - 1, rule - 1 != first) : rule == 0 ? null : new(rule, true);
        return rule < last ? new(rule + 1, true) : rule == Ids.Count - 1 ? null : new(rule, false);
    }

    /// <summary>The list with a rule put there, as the kernel is going to say it.</summary>
    public RuleLayout Moving(int from, Place to)
    {
        int rule = Ids[from];
        List<int> ids = [.. Ids.Where(i => i != rule)];
        var own = _blocks.Find(b => b.Rules.Contains(rule))!;
        var blocks = _blocks.Select(b => b with { Rules = [.. b.Rules.Where(r => r != rule)] }).Where(b => b.Rules.Count > 0).ToList();
        if (ids.Count == 0) return this;
        int beside = ids[Math.Clamp(to.Under ? to.At - 1 : to.At, 0, ids.Count - 1)];
        var block = blocks.Find(b => b.Rules.Contains(beside))!;
        ids.Insert(Math.Min(to.At, ids.Count), rule);
        var comments = _comments;
        // What is written over and under a rule that stands alone goes with it.
        if (own.Rules.Count == 1 && (own.Above ?? own.Below) is not null)
        {
            if (to.Under ? block.Rules[^1] == beside : block.Rules.Count == 1 && block.Above is not null)
            {
                int i = blocks.IndexOf(block);
                blocks.Insert(to.Under ? i + 1 : i, own with { Spaced = !to.Under && block.Spaced, Rules = [rule] });
                if (!to.Under) blocks[i + 1] = block with { Spaced = false };
                return new(ids, blocks, comments);
            }
            if (comments.TryGetValue(rule, out var said)) comments = new(comments) { [rule] = said with { Beside = said.Text } };
        }
        block.Rules.Insert(block.Rules.IndexOf(beside) + (to.Under ? 1 : 0), rule);
        return new(ids, blocks, comments);
    }

    /// <summary>Who the rules are that are there now, by who they were.</summary>
    public static IReadOnlyList<int> Identify(IReadOnlyList<RuleOrigin> now, IReadOnlyList<RuleOrigin> old, IReadOnlyList<int> ids)
    {
        if (old.Count != ids.Count) return [.. Enumerable.Range(0, now.Count)];
        var free = new Dictionary<string, Queue<int>>();
        for (int i = 0; i < old.Count; i++)
        {
            string key = old[i].Rule.GetRawText();
            if (!free.TryGetValue(key, out var same)) free[key] = same = new();
            same.Enqueue(i);
        }
        var found = now.Select(r => free.GetValueOrDefault(r.Rule.GetRawText()) is { Count: > 0 } same ? same.Dequeue() : (int?)null).ToArray();
        var left = Enumerable.Range(0, old.Count).Except(found.OfType<int>()).ToHashSet();
        // Changed in its place, or under the same name.
        for (int i = 0; i < now.Count; i++)
        {
            if (found[i] is not null) continue;
            string? name = RuleText.Name(now[i].Rule);
            int? named = name is null ? null : left.Where(l => RuleText.Name(old[l].Rule) == name).Select(l => (int?)l).FirstOrDefault();
            if ((named ?? (left.Contains(i) ? i : null)) is not { } was) continue;
            found[i] = was;
            left.Remove(was);
        }
        int next = ids.DefaultIfEmpty(-1).Max() + 1;
        return [.. found.Select(was => was is { } w ? ids[w] : next++)];
    }
}
