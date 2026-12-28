using System.Text;
using System.Text.RegularExpressions;

namespace Rivulet;

/// <summary>
/// A group's name filter in two parts: what the user wrote, and the exact names picked one at
/// a time, kept at the end as `^(?:a|b)$` so the kernel still gets one expression.
/// </summary>
public sealed record NamePattern(string Custom, IReadOnlyList<string> Names)
{
    private const string Head = "^(?:", Tail = ")$", Meta = "\\.+*?()|[]{}^$", Escaped = Meta + "#&-~";

    public static NamePattern Of(string pattern)
    {
        for (int at = 0; (at = pattern.IndexOf(Head, at, StringComparison.Ordinal)) >= 0; at += Head.Length)
            if ((at == 0 || pattern[at - 1] == '|') && pattern.EndsWith(Tail, StringComparison.Ordinal) && Split(pattern.AsSpan(at + Head.Length, pattern.Length - at - Head.Length - Tail.Length)) is { } names)
                return new(at == 0 ? "" : pattern[..(at - 1)], names);
        return new(pattern, []);
    }

    public string Pattern => string.Join('|', new[] { Custom, Names.Count == 0 ? "" : Head + string.Join('|', Names.Select(Escape)) + Tail }.Where(p => p.Length > 0));

    public static string Escape(string name) => string.Concat(name.Select(c => Meta.Contains(c) ? "\\" + c : c.ToString()));

    /// <summary>Escaped names between bare `|`; null when something else is in there.</summary>
    private static List<string>? Split(ReadOnlySpan<char> body)
    {
        var names = new List<string>();
        var name = new StringBuilder();
        for (int i = 0; i < body.Length; i++)
        {
            if (body[i] == '|')
            {
                names.Add(name.ToString());
                name.Clear();
            }
            else if (body[i] == '\\')
            {
                if (++i >= body.Length || !Escaped.Contains(body[i])) return null;
                name.Append(body[i]);
            }
            else if (Meta.Contains(body[i])) return null;
            else name.Append(body[i]);
        }
        names.Add(name.ToString());
        return names.Contains("") ? null : names;
    }
}

/// <summary>
/// The nodes taken of subscriptions that share one filter. The kernel takes subscriptions whole
/// and narrows them by one pattern to keep and one to leave out; a node picked by itself is an
/// exact name in those patterns.
/// </summary>
public sealed class GroupPick
{
    private readonly Func<string, IReadOnlyList<string>> _nodes;
    private readonly List<string> _sources;

    public IReadOnlyList<string> Sources => _sources;
    public NamePattern Include { get; private set; }
    public NamePattern Exclude { get; private set; }

    /// <param name="nodes">A subscription's nodes by the names the patterns see.</param>
    public GroupPick(IEnumerable<string> sources, NamePattern include, NamePattern exclude, Func<string, IReadOnlyList<string>> nodes) =>
        (_sources, Include, Exclude, _nodes) = ([.. sources], include, exclude, nodes);

    /// <summary>The names the patterns let through; null when one is no regular expression.</summary>
    public static IReadOnlyList<string>? Passing(IEnumerable<string> names, string include, string exclude)
    {
        try
        {
            var limit = TimeSpan.FromMilliseconds(200);
            Regex? keep = include.Length == 0 ? null : new(include, RegexOptions.CultureInvariant, limit), drop = exclude.Length == 0 ? null : new(exclude, RegexOptions.CultureInvariant, limit);
            return [.. names.Where(n => keep?.IsMatch(n) != false && drop?.IsMatch(n) != true)];
        }
        catch (Exception e) when (e is ArgumentException or RegexMatchTimeoutException)
        {
            return null;
        }
    }

    public IReadOnlyList<string> Taken(string source) => _sources.Contains(source) ? Passing(_nodes(source), Include.Pattern, Exclude.Pattern) ?? [] : [];

    /// <summary>Nothing is known of its nodes yet: it is taken whole or not at all, and says nothing about the patterns.</summary>
    private bool Unread(string source) => _nodes(source).Count == 0;

    /// <summary>True when the group takes all of a subscription, false for none, null for some.</summary>
    public bool? State(string source) => Unread(source) ? _sources.Contains(source) : Taken(source).Count is var n && n == 0 ? false : n == _nodes(source).Count ? true : null;

    /// <summary>All of a subscription, or none of it.</summary>
    public void Toggle(string source)
    {
        if (State(source) == true) _sources.Remove(source);
        else
        {
            var all = _nodes(source);
            var others = _sources.Where(s => s != source).ToDictionary(s => s, Taken);
            if (!_sources.Contains(source)) _sources.Add(source);
            Exclude = Without(Exclude, all.Contains);
            if (Include is { Custom: "", Names.Count: > 0 })
            {
                // The others' picks said as what they leave out, so this one can pass whole.
                foreach (var (other, kept) in others) Exclude = With(Exclude, _nodes(other).Except(kept));
                Include = new("", []);
            }
            else if (Include.Custom.Length > 0) Include = With(Include, all);
        }
        Tidy();
    }

    /// <summary>One node in or out.</summary>
    public void Toggle(string source, string name)
    {
        if (Taken(source).Contains(name))
        {
            // Without its last name the pattern would let everything through.
            if (Without(Include, n => n == name) is { Pattern.Length: > 0 } rest) Include = rest;
            if (Taken(source).Contains(name)) Exclude = With(Exclude, [name]);
        }
        else
        {
            bool first = _sources.Count == 0, added = !_sources.Contains(source), open = Include.Pattern.Length == 0;
            if (added) _sources.Add(source);
            Exclude = Without(Exclude, n => n == name);
            if (open ? first : !Taken(source).Contains(name)) Include = With(Include, [name]);
            // Nothing else of a subscription that came in for this node.
            if (added) Exclude = With(Exclude, Taken(source).Where(n => n != name));
        }
        Tidy();
    }

    /// <summary>Keeps only the nodes with `text` in their names, of this subscription and the ones already taken.</summary>
    public void Match(string source, string text)
    {
        if (!_sources.Contains(source)) _sources.Add(source);
        Include = new(NamePattern.Escape(text), []);
    }

    /// <summary>Writes the patterns; the nodes picked by themselves stay.</summary>
    public void Narrow(string include, string exclude) => (Include, Exclude) = (Include with { Custom = include }, Exclude with { Custom = exclude });

    /// <summary>Drops the nodes picked by themselves; the written patterns stay.</summary>
    public void Unpick() => (Include, Exclude) = (Include with { Names = [] }, Exclude with { Names = [] });

    private static NamePattern With(NamePattern p, IEnumerable<string> names) => p with { Names = [.. p.Names.Union(names)] };
    private static NamePattern Without(NamePattern p, Func<string, bool> gone) => p with { Names = [.. p.Names.Where(n => !gone(n))] };

    /// <summary>Drops subscriptions nothing is taken from, names none of them has, and picks that narrow nothing any more.</summary>
    private void Tidy()
    {
        var kept = _sources.Where(s => Unread(s) || Taken(s).Count > 0).ToList();
        _sources.Clear();
        _sources.AddRange(kept);
        if (_sources.Exists(Unread)) return;
        var known = _sources.SelectMany(_nodes).ToHashSet();
        Include = Without(Include, n => !known.Contains(n));
        Exclude = Without(Exclude, n => !known.Contains(n));
        if (Include is { Custom: "", Names.Count: > 0 } && _sources.All(s => Passing(_nodes(s), "", Exclude.Pattern)?.Count == Taken(s).Count)) Include = new("", []);
    }
}
