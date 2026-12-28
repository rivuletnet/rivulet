using System.Text.Json.Nodes;

namespace Rivulet;

/// <summary>
/// A subscription member at a particular position with its own filter.
/// </summary>
public sealed record GroupSource(string Name, int Copy, JsonObject Value)
{
    public NamePattern Include => NamePattern.Of(FieldText.Text(Value["include"]));
    public NamePattern Exclude => NamePattern.Of(FieldText.Text(Value["exclude"]));

    internal GroupSource With(NamePattern include, NamePattern exclude)
    {
        var o = Value.DeepClone().AsObject();
        foreach (var (key, pattern) in new[] { ("include", include.Pattern), ("exclude", exclude.Pattern) })
            if (pattern.Length == 0) o.Remove(key); else o[key] = pattern;
        return this with { Value = o };
    }
}

/// <summary>One of a group's members: a node, group or endpoint by its name, or what the group takes of a subscription.</summary>
public sealed record GroupRow(string Name, GroupSource? Source)
{
    /// <summary>No name has a line's end in it.</summary>
    public string Key => Source is { } s ? $"{s.Copy}\n{s.Name}" : Name;
}

/// <summary>A group's members in order, as they are edited.</summary>
public sealed class GroupMembers
{
    /// <summary>The settings of a group that are written here.</summary>
    public static IReadOnlyList<string> Fields { get; } = ["members"];

    private readonly Func<string, IReadOnlyList<string>> _nodes;
    private readonly List<GroupRow> _rows = [];

    /// <param name="nodes">A subscription's nodes by the names the filters see.</param>
    public GroupMembers(JsonObject group, Func<string, IReadOnlyList<string>> nodes)
    {
        _nodes = nodes;
        foreach (var member in group["members"] as JsonArray ?? [])
            if (member is JsonObject value) Put(FieldText.Text(value["subscription"]), value.DeepClone().AsObject()); else _rows.Add(new(FieldText.Text(member), null));
    }

    private void Put(string name, JsonObject? value = null)
    {
        int copy = 0;
        while (Sources.Any(s => (s.Name, s.Copy) == (name, copy))) copy++;
        _rows.Add(new(name, new(name, copy, value ?? new() { ["subscription"] = name })));
    }

    public IReadOnlyList<GroupRow> Rows => _rows;
    /// <summary>The members given by name.</summary>
    public IReadOnlyList<string> Names => [.. _rows.Where(r => r.Source is null).Select(r => r.Name)];
    public IReadOnlyList<GroupSource> Sources => [.. _rows.Select(r => r.Source).OfType<GroupSource>()];

    /// <summary>Puts them into the group; what it has besides stays.</summary>
    public void Write(JsonObject group)
    {
        void Set(string key, JsonNode? value)
        {
            if (value is null or JsonArray { Count: 0 }) group.Remove(key); else group[key] = value;
        }
        Set("members", new JsonArray([.. _rows.Select(r => r.Source is { } s ? s.Value.DeepClone() : (JsonNode)r.Name)]));
    }

    // Changing

    public void Add(string member)
    {
        if (Names.Contains(member)) return;
        _rows.Add(new(member, null));
    }

    public void Remove(string key) => _rows.RemoveAll(r => r.Key == key);

    public void Arrange(IEnumerable<string> keys)
    {
        var next = keys.Select(k => _rows.Find(r => r.Key == k)).OfType<GroupRow>().ToList();
        if (next.Count != _rows.Count) return;
        _rows.Clear();
        _rows.AddRange(next);
    }

    /// <summary>Writes one source's filter; the nodes picked one by one stay.</summary>
    public void Narrow(string key, string include, string exclude)
    {
        if (Sources.FirstOrDefault(s => new GroupRow(s.Name, s).Key == key) is { } source) Pick(source.Name, source, p => p.Narrow(include, exclude));
    }

    // The nodes

    private static bool Passes(GroupSource source, string node) => GroupPick.Passing([node], source.Include.Pattern, source.Exclude.Pattern) is { Count: > 0 };

    /// <summary>The nodes each source gives, by its row's key: what one before it already gave is not given twice.</summary>
    public IReadOnlyDictionary<string, IReadOnlyList<string>> Given
    {
        get
        {
            var given = new HashSet<(string, string)>();
            return _rows.Where(r => r.Source is not null).ToDictionary(r => r.Key, r =>
                (IReadOnlyList<string>)[.. (GroupPick.Passing(_nodes(r.Name), r.Source!.Include.Pattern, r.Source.Exclude.Pattern) ?? []).Where(n => given.Add((r.Name, n)))]);
        }
    }

    /// <summary>The nodes of a subscription the group has, wherever it stands.</summary>
    public IReadOnlyList<string> Taken(string source)
    {
        var given = Given;
        return [.. _rows.Where(r => r.Source?.Name == source).SelectMany(r => given[r.Key])];
    }

    /// <summary>True when the group has all of a subscription, false for none, null for some.</summary>
    public bool? State(string source)
    {
        // Nothing is known of its nodes yet: it is taken whole or not at all.
        if (_nodes(source).Count is var all && all == 0) return Sources.Any(s => s.Name == source);
        return Taken(source).Count is var taken && taken == 0 ? false : taken == all ? true : null;
    }

    /// <summary>All of a subscription, or none of it. Taken whole, its last place has what the others leave.</summary>
    public void Toggle(string source)
    {
        if (State(source) == true) _rows.RemoveAll(r => r.Source?.Name == source);
        else Pick(source, Sources.LastOrDefault(s => s.Name == source), p => p.Toggle(source));
    }

    /// <summary>One node in or out: out of every place that has it, into the last one.</summary>
    public void Toggle(string source, string node)
    {
        var theirs = Sources.Where(s => s.Name == source).ToList();
        var having = theirs.FindAll(s => Passes(s, node));
        if (having.Count == 0) Pick(source, theirs.LastOrDefault(), p => p.Toggle(source, node));
        foreach (var place in having) Pick(source, place, p => p.Toggle(source, node));
    }

    private void Pick(string source, GroupSource? at, Action<GroupPick> change)
    {
        var none = NamePattern.Of("");
        var pick = new GroupPick(at is null ? [] : [source], at?.Include ?? none, at?.Exclude ?? none, _nodes);
        change(pick);
        int i = at is null ? -1 : _rows.FindIndex(r => r.Source == at);
        if (!pick.Sources.Contains(source))
        {
            if (i >= 0) _rows.RemoveAt(i);
            return;
        }
        if (i < 0) { Put(source); i = _rows.Count - 1; }
        _rows[i] = _rows[i] with { Source = _rows[i].Source!.With(pick.Include, pick.Exclude) };
    }
}
