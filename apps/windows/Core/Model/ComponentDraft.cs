using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>A node or a group being made or changed, and the groups it is in.</summary>
public sealed class ComponentDraft
{
    private readonly KernelStore _store;
    private readonly JsonElement? _was;
    private readonly JsonObject _start;
    private readonly Dictionary<string, bool> _startMember;
    /// <summary>The configuration follows another device's, and this is one added to it here.</summary>
    private readonly bool _added;
    /// <summary>It is in the file, and another of its name, or none, is in effect.</summary>
    private readonly bool _idle;
    /// <summary>A group's members, which <see cref="Value"/> has as they were.</summary>
    private readonly GroupMembers? _group;

    /// <summary>Its name in the configuration; null for a new one.</summary>
    public string? Original { get; }
    public string Section { get; }
    public JsonObject Value { get; private set; }
    /// <summary>For a node: whether each group has it.</summary>
    public Dictionary<string, bool> MemberOf { get; } = [];

    private ComponentDraft(KernelStore store, string? original, string section, JsonObject value, JsonElement? was, IEnumerable<string>? groups)
    {
        (_store, Original, Section, Value, _was) = (store, original, section, value, was);
        var config = store.Summary.Config;
        _idle = original is not null && store.WithoutEffect(FollowAdded.Node, original);
        _added = store.Followed && section == "nodes";
        if (_added) MemberOf = FollowedFile.MemberOf(original, "members", store.Config!.File.Config, config);
        foreach (string g in _added && original is null ? groups ?? [] : []) MemberOf[g] = true;
        if (!_added) MemberOf = section == "groups" ? [] : DeviceShape.List(config, "groups").Select(g => DeviceShape.Text(g, "name")).OfType<string>().Distinct().ToDictionary(g => g, g => groups?.Contains(g) ?? Listed(g, original));
        if (section == "groups") _group = new(value, NodesOf);
        (_start, _startMember) = (Written, new(MemberOf));
    }

    /// <summary>The value as the configuration has it.</summary>
    private JsonObject Written
    {
        get
        {
            var o = Value.DeepClone().AsObject();
            _group?.Write(o);
            return o;
        }
    }

    private bool Listed(string group, string? name) => name is not null && Members(group).Contains(name);
    private List<string> Members(string group) => [.. DeviceShape.List(ComponentChange.Find(_store.Summary.Config, "groups", group), "members").Select(RuleText.Plain)];

    /// <summary>One the configuration has; null for a built-in one or a subscription's node.</summary>
    public static ComponentDraft? Of(KernelStore store, string name)
    {
        if (store.WithoutEffect(FollowAdded.Node, name) && ComponentChange.Find(store.Config!.File.Config, "nodes", name) is { } own) return new(store, name, "nodes", FieldText.Object(own), own, null);
        foreach (string section in new[] { "nodes", "groups" })
            if (ComponentChange.Find(store.Summary.Config, section, name) is { } value) return new(store, name, section, Whole(value, section), value, null);
        return null;
    }

    /// <summary>A group may leave out its type.</summary>
    private static JsonObject Whole(JsonElement value, string section)
    {
        var o = FieldText.Object(value);
        if (section == "groups") o["type"] ??= "selector";
        return o;
    }

    private static string Free(KernelStore store, string name) => EndpointKind.Unique(name, store.Taken);

    /// <param name="group">The group it is put into.</param>
    public static ComponentDraft? NewNode(KernelStore store, string? group)
    {
        if (store.Catalog.OfRole(Role.Node).FirstOrDefault() is not { } spec) return null;
        return new(store, null, "nodes", ComponentChange.New(spec, Free(store, spec.Type), store.Catalog), null, group is null ? [] : [group]);
    }

    /// <summary>A new node with another's settings, in the same groups.</summary>
    public static ComponentDraft? Like(KernelStore store, string name)
    {
        if (Of(store, name) is not { Section: "nodes" } like) return null;
        like.Value["name"] = Free(store, name);
        return new(store, null, "nodes", like.Value, null, like.MemberOf.Where(m => m.Value).Select(m => m.Key));
    }

    public static ComponentDraft NewGroup(KernelStore store) =>
        new(store, null, "groups", new() { ["type"] = "selector", ["name"] = Free(store, "group") }, null, null);

    public bool IsGroup => Section == "groups";
    public string Type => FieldText.Text(Value["type"]);
    public Catalog.TypeSpec? Spec => _store.Catalog.Spec(Type);
    public IEnumerable<Catalog.TypeSpec> Types => _store.Catalog.OfRole(IsGroup ? Role.Group : Role.Node);

    public string Name
    {
        get => FieldText.Text(Value["name"]);
        set => Value["name"] = value;
    }

    public void SetType(string type)
    {
        if (type != Type && _store.Catalog.Spec(type) is { } spec) Value = ComponentChange.Retyped(Value, spec, _store.Catalog);
    }

    /// <summary>The name the last link gave.</summary>
    private string? _linked;

    /// <summary>Takes the settings a share link gave; its name only while the user gave none.</summary>
    public void Take(JsonElement node)
    {
        string name = Name, first = FieldText.Text(_start["name"]);
        bool named = name != (_linked ?? first);
        Value = FieldText.Object(node);
        if (named) Name = name;
        else _linked = Name = Free(_store, Name.Trim() is { Length: > 0 } given ? given.Replace('/', '-') : first);
    }

    public bool Touched => !JsonNode.DeepEquals(Written, _start) || MemberOf.Any(m => _startMember[m.Key] != m.Value);

    /// <summary>Whether anything but the name a new one was given is filled in.</summary>
    public bool Filled => Original is not null || Touched;

    /// <summary>Whether a group would be left with nothing if it gave this node up.</summary>
    public bool IsOnlyMember(string group) => Original is { } name && Members(group) is [var only] && only == name && DeviceShape.List(ComponentChange.Find(_store.Summary.Config, "groups", group), "members").Count() == 1;

    public string? Problem
    {
        get
        {
            var taken = _store.Taken;
            if (Original is not null && !(_idle && ComponentChange.Names(_store.Summary.Config).Contains(Original))) taken.Remove(Original);
            if (ComponentChange.Problem(Written, taken, _store.Catalog) is { } wrong) return wrong;
            if (!IsGroup) return null;
            if (Group.Sources.Any(s => GroupPick.Passing([], s.Include.Pattern, s.Exclude.Pattern) is null)) return L.Get("InvalidNameRegex");
            return Group.Names.Intersect(Barred).FirstOrDefault() is { } round ? L.F("RefersBackToThisGroup", round) : null;
        }
    }

    public (string From, string To)? Renamed => Original is { } was && Name.Trim() is var name && name != was ? (was, name) : null;

    /// <summary>What a new name changes besides, in words.</summary>
    public IReadOnlyList<string> Follows => Renamed is var (from, _) ? ComponentChange.Mentions(from, _store.Summary.Config, _store.Catalog) : [];

    public Edit? Edit
    {
        get
        {
            if (Original is not null && !Touched) return null;
            var value = Written;
            value["name"] = Name.Trim();
            // A type the file leaves out stays out.
            if (IsGroup && Type == "selector" && DeviceShape.Get(_was, "type") is null) value.Remove("type");
            var members = MemberOf.Where(m => _startMember[m.Key] != m.Value || Original is null && m.Value).ToDictionary();
            JsonArray? On(JsonElement config, bool file)
            {
                string? original = _idle && !file ? null : Original;
                var there = original is null ? null : ComponentChange.Find(config, Section, original);
                if (original is null ? ComponentChange.Names(config).Contains(Name.Trim()) : there is not { } now || !JsonElement.DeepEquals(now, _was!.Value)) return null;
                return _added && file ? FollowedFile.Save(value, Section, original, members, config) : ComponentChange.Save(value, Section, original, members, config);
            }
            return new(L.F("NamedAction", (Original is null ? Words.Reason("component.added") : L.Get("EditAction")), Original ?? Name.Trim()), view => On(view.Config, false) is { } effective ? new(effective, On(view.File.Config, true)) : null)
            {
                OverlayNote = Original is null ? "+ " + Name.Trim() : "~ " + Original,
                Renamed = Renamed is var (from, to) ? (Section, from, to) : null,
            };
        }
    }

    // A group's members

    /// <summary>A group's members in order; ask only a group for it.</summary>
    public GroupMembers Group => _group!;

    /// <summary>What cannot be a member: whatever leads back to this group.</summary>
    public IReadOnlySet<string> Barred => ComponentChange.Upstream(Original ?? Name, _store.Summary.Config);

    /// <summary>What can be a member, groups first.</summary>
    public IReadOnlyList<string> Candidates
    {
        get
        {
            var barred = Barred;
            return [.. _store.Summary.Components.Where(c => !barred.Contains(c.Name)).OrderBy(c => c.Role == Role.Group ? 0 : 1).Select(c => c.Name)];
        }
    }

    public string? Default => FieldText.Text(Value["default"]) is { Length: > 0 } name ? name : null;
    /// <summary>Whether the user picks the member, and so one is picked at first.</summary>
    public bool HasDefault => Spec?.Fields.Any(f => f.Name == "default") == true;

    public void SetDefault(string? member)
    {
        if (member is null) Value.Remove("default"); else Value["default"] = member;
    }

    /// <summary>Changes which members there are; the default goes with the member or the node it is.</summary>
    public void Regroup(Action<GroupMembers> change)
    {
        bool There(string member) => Group.Names.Contains(member) || Sources.Any(s =>
            member.StartsWith(s + "/", StringComparison.Ordinal) && Group.State(s) == true || Group.Taken(s).Any(n => n == member || $"{s}/{n}" == member));
        bool was = Default is { } chosen && There(chosen);
        change(Group);
        if (was && !There(Default!)) SetDefault(null);
    }

    public void ToggleMember(string name) => Regroup(g =>
    {
        if (g.Names.Contains(name)) g.Remove(name); else g.Add(name);
    });

    /// <summary>The subscriptions there are to take nodes from.</summary>
    public IReadOnlyList<string> Sources => _store.Summary.Subscriptions;
    /// <summary>A subscription's nodes by their names inside it.</summary>
    public IReadOnlyList<string> NodesOf(string source) => [.. _store.Members(source).Select(m => Nodes.Short(m, [source]))];
}

/// <summary>Deleting a node, a group, a subscription or a rule set.</summary>
public static class Removal
{
    /// <summary>What goes with it and what stands in its way; null for one without effect, which nothing uses.</summary>
    public static ComponentRemoval? Look(KernelStore store, string section, string name) => store.WithoutEffect(section, name) ? null : new(name, section, store.Summary.Config, store.Catalog, store.Summary.Label);

    public static Edit Of(KernelStore store, string section, string name)
    {
        bool idle = store.WithoutEffect(section, name), followed = store.Followed;
        var was = ComponentChange.Find(idle ? store.Config!.File.Config : store.Summary.Config, section, name);
        JsonArray? On(JsonElement config, bool file) => ComponentChange.Find(config, section, name) is not { } now || was is not { } then || !JsonElement.DeepEquals(now, then) ? null
            : file && followed ? FollowedFile.Remove(name, section) : new ComponentRemoval(name, section, config, store.Catalog).Ops;
        // One without effect leaves nothing to change but the file.
        return new(Words.Text(TextTable.Message, "history_source_removed/unknown", new Dictionary<string, string> { ["name"] = name }), view => (idle ? [] : On(view.Config, false)) is { } effective ? new(effective, On(view.File.Config, true)) : null)
        { OverlayNote = "− " + name };
    }
}
