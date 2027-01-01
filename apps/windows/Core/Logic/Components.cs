using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>Changes to nodes, groups, endpoints, subscriptions and rule sets as the kernel's patch operations, by section and name.</summary>
public static class ComponentChange
{
    /// <summary>The parts that share one set of names.</summary>
    private static readonly string[] Named = ["nodes", "groups", "endpoints", "subscriptions"];

    public static JsonObject Op(string op, string section, string name, JsonNode? value = null)
    {
        var o = new JsonObject { ["op"] = op, ["section"] = section, ["name"] = name };
        if (value is not null) o["value"] = value.DeepClone();
        return o;
    }

    private static string? Name(JsonElement c) => DeviceShape.Text(c, "name");

    public static JsonElement? Find(JsonElement? config, string section, string name) =>
        DeviceShape.List(config, section).Where(c => Name(c) == name).Select(c => (JsonElement?)c).FirstOrDefault();

    /// <summary>Every name taken in a configuration, the built-in outbounds among them.</summary>
    public static HashSet<string> Names(JsonElement config) =>
        [.. Named.SelectMany(s => DeviceShape.List(config, s)).Select(Name).OfType<string>(), "direct", "block"];

    /// <summary>The names in a list; a subscription's nodes in place among a group's members are none.</summary>
    public static List<string> Texts(JsonNode? list) => list is JsonArray a ? [.. a.Where(m => m is not JsonObject).Select(FieldText.Text)] : [];

    /// <summary>
    /// Sets a list, or leaves it out when it is empty. What it has besides names, a
    /// subscription's nodes in place, stays before the name it was before, so that a name after
    /// it never comes to stand in front of it.
    /// </summary>
    public static void Set(JsonObject o, string key, IReadOnlyCollection<string> list, Func<string, string>? now = null)
    {
        JsonNode?[] old = o[key] is JsonArray a ? [.. a] : [];
        var next = list.Select(m => (JsonNode?)m).ToList();
        int At(JsonNode? item) => item is JsonObject
            ? next.FindIndex(n => JsonNode.DeepEquals(n, item))
            : next.FindIndex(n => n is not JsonObject && FieldText.Text(n) == (now is null ? FieldText.Text(item) : now(FieldText.Text(item))));
        for (int i = 0; i < old.Length; i++)
        {
            if (old[i] is not JsonObject item) continue;
            int after = old[(i + 1)..].Where(m => m is not JsonObject).Select(At).FirstOrDefault(n => n >= 0, -1);
            int before = old[..i].Reverse().Select(At).FirstOrDefault(n => n >= 0, -1);
            next.Insert(after >= 0 ? after : before + 1, item.DeepClone());
        }
        if (next.Count == 0) o.Remove(key); else o[key] = new JsonArray([.. next]);
    }

    /// <summary>Whether a group has nothing left to take from.</summary>
    private static bool Bare(JsonObject group) => group["members"] is not JsonArray { Count: > 0 };

    /// <summary>The groups `change` alters, as operations.</summary>
    private static IEnumerable<JsonNode> Groups(JsonElement config, string? but, Func<string, JsonObject, bool> change)
    {
        foreach (var g in DeviceShape.List(config, "groups"))
        {
            if (Name(g) is not { } name || name == but) continue;
            var o = FieldText.Object(g);
            if (change(name, o) && !JsonNode.DeepEquals(o, FieldText.Object(g))) yield return Op("upsert", "groups", name, o);
        }
    }

    private static void Rename(JsonObject group, string from, string to)
    {
        if (group["members"] is JsonArray rows)
            for (int i = 0; i < rows.Count; i++)
                if (rows[i] is JsonObject source) { if (FieldText.Text(source["subscription"]) == from) source["subscription"] = to; }
                else if (FieldText.Text(rows[i]) == from) rows[i] = to;
        if (FieldText.Text(group["default"]) == from) group["default"] = to;
    }

    private static void Drop(JsonObject group, string name)
    {
        if (Texts(group["members"]) is var list && list.Remove(name)) Set(group, "members", list);
        if ((group["members"] as JsonArray)?.RemoveAll(m => m is JsonObject o && FieldText.Text(o["subscription"]) == name) > 0 && group["members"] is JsonArray { Count: 0 }) group.Remove("members");
        if (FieldText.Text(group["default"]) != name) return;
        if (Texts(group["members"]).FirstOrDefault() is { } first) group["default"] = first; else group.Remove("default");
    }

    public static JsonObject Rename(string section, string from, string to) => new() { ["op"] = "rename", ["section"] = section, ["name"] = from, ["to"] = to };

    /// <summary>`value`, new or in place of `original`, whose new name is given first.</summary>
    public static IReadOnlyList<JsonObject> Put(JsonObject value, string section, string? original, JsonElement config)
    {
        string name = FieldText.Text(value["name"]);
        if (original is null || original == name || Find(config, section, original) is not { } was) return [Op("upsert", section, name, value)];
        var same = FieldText.Object(was);
        same["name"] = name;
        return JsonNode.DeepEquals(same, value) ? [Rename(section, original, name)] : [Rename(section, original, name), Op("upsert", section, name, value)];
    }

    /// <summary>
    /// Saves `value`, new or in place of `original`, and puts it into the groups `memberOf`
    /// says, out of the others. A new name is given by the kernel, which changes it wherever
    /// the configuration uses it.
    /// </summary>
    public static JsonArray Save(JsonObject value, string section, string? original, IReadOnlyDictionary<string, bool> memberOf, JsonElement config)
    {
        string name = FieldText.Text(value["name"]);
        JsonArray ops = [.. Put(value, section, original, config)];
        foreach (var op in Groups(config, section == "groups" ? original ?? name : null, (group, o) =>
        {
            if (!memberOf.TryGetValue(group, out bool wanted) || wanted == Texts(o["members"]).Contains(original ?? name)) return false;
            if (original is not null) Rename(o, original, name);
            if (wanted) Set(o, "members", [.. Texts(o["members"]), name]); else Drop(o, name);
            // The kernel takes no group without members; the user is told before it comes to this.
            return !Bare(o);
        })) ops.Add(op);
        return ops;
    }

    /// <summary>Every place outside the groups that names an outbound, in words.</summary>
    internal static IEnumerable<string> Uses(string name, JsonElement config, Catalog catalog)
    {
        int i = 0;
        foreach (var rule in DeviceShape.List(config, "rules"))
        {
            i++;
            if (DeviceShape.Text(rule, "to") == name) yield return L.F("RuleNumber", i) + (RuleText.Name(rule) is { } named ? L.F("QuotedName", named) : "");
        }
        if (DeviceShape.Text(config, "final") == name) yield return L.Get("DefaultRoute");
        foreach (string section in new[] { "nodes", "endpoints", "subscriptions", "rule_sets", "dns.servers" })
            foreach (var c in section == "dns.servers" ? DeviceShape.List(DeviceShape.Get(config, "dns"), "servers") : DeviceShape.List(config, section))
            {
                if (Name(c) is not { } other || other == name) continue;
                var hit = Detours(c, section, catalog).Where(f => DeviceShape.Text(c, f.Key) == name).ToList();
                if (hit.Count > 0) yield return Words.Whose(other, string.Join(L.Get("ListSeparator"), hit.Select(f => f.Title)));
            }
    }

    /// <summary>The fields of a component that name an outbound it goes through.</summary>
    internal static IEnumerable<(string Key, string Title)> Detours(JsonElement c, string section, Catalog catalog) => section is "nodes" or "endpoints"
        ? catalog.Spec(DeviceShape.Text(c, "type") ?? "")?.Fields.Where(f => f.Reference).Select(f => (f.Name, f.Title)) ?? []
        : [section == "dns.servers" ? ("detour", L.Get("Outbound")) : ("download_detour", L.Get("DownloadVia"))];

    /// <summary>Everything that names a component, in words: what a new name for it changes.</summary>
    public static IReadOnlyList<string> Mentions(string name, JsonElement config, Catalog catalog) =>
    [
        .. DeviceShape.List(config, "groups").Where(g => Name(g) != name && DeviceShape.List(g, "members").Any(m => RuleText.Plain(m) == name || DeviceShape.Text(m, "subscription") == name) || Name(g) != name && DeviceShape.Text(g, "default") == name)
            .Select(g => L.F("NamedGroup", Nodes.GroupLabel(Name(g)!))),
        .. Uses(name, config, catalog),
    ];

    /// <summary>What leads to a component, itself included: a group cannot take any of these as a member.</summary>
    public static HashSet<string> Upstream(string name, JsonElement config)
    {
        var found = new HashSet<string> { name };
        var all = Named.SelectMany(s => DeviceShape.List(config, s)).ToList();
        for (bool more = true; more;)
        {
            more = false;
            foreach (var c in all)
                if (Name(c) is { } own && !found.Contains(own) && (DeviceShape.List(c, "members").Any(m => found.Contains(RuleText.Plain(m))) || DeviceShape.Text(c, "detour") is { } next && found.Contains(next)))
                    more = found.Add(own);
        }
        return found;
    }

    /// <summary>What a component lacks before it can be saved, in words.</summary>
    /// <param name="taken">Names of the other components.</param>
    public static string? Problem(JsonObject value, IReadOnlySet<string> taken, Catalog catalog)
    {
        string name = FieldText.Text(value["name"]).Trim(), type = FieldText.Text(value["type"]);
        if (name.Length == 0) return L.Get("NameIsMissing");
        if (name.Any(char.IsControl) || name.Contains('/')) return L.Get("ThisNameIsNotAllowed");
        if (taken.Contains(name)) return L.F("AlreadyExists", name);
        if (catalog.Spec(type) is not { } spec) return L.F("UnknownType", type);
        if (spec.Role == Role.Group) return Bare(value) ? L.Get("NoMembers") : null;
        foreach (var f in spec.Fields)
        {
            if ((f.Required || f.Name == spec.Server) && FieldText.Empty(value[f.Name])) return L.F("MissingValue", f.Title);
            if (value[f.Name] is { } v && v.GetValueKind() == JsonValueKind.String && catalog.Input(f).Kind == Catalog.InputKind.Number) return L.F("MustBeANumber", f.Title);
        }
        return null;
    }

    /// <summary>A new component of a type; what the type needs and has only one sensible start for is filled in.</summary>
    public static JsonObject New(Catalog.TypeSpec spec, string name, Catalog catalog)
    {
        var o = new JsonObject { ["type"] = spec.Type, ["name"] = name };
        foreach (var f in spec.Primary.Where(f => f.Required && f.Name != spec.Server))
        {
            var (kind, choices) = catalog.Input(f);
            if ((Catalog.Default(f) ?? (kind == Catalog.InputKind.Choice ? choices[0].Value : null)) is { } start) o[f.Name] = JsonNode.Parse(start.GetRawText());
        }
        return o;
    }

    /// <summary>Only keep shared inputs. A switch can share a name with a nested password.</summary>
    public static JsonObject Retyped(JsonObject value, Catalog.TypeSpec spec, Catalog catalog)
    {
        var o = New(spec, FieldText.Text(value["name"]), catalog);
        var old = catalog.Spec(FieldText.Text(value["type"]))?.Fields.ToDictionary(f => f.Name);
        foreach (var f in spec.Fields)
            if (value[f.Name] is { } v && old is not null && old.TryGetValue(f.Name, out var previous) && catalog.Input(previous).Kind == catalog.Input(f).Kind)
                o[f.Name] = v.DeepClone();
        return o;
    }
}

/// <summary>
/// Deleting a node, a group or a subscription: groups stop using it, and one left with nothing
/// goes too. What else names something that goes has to be changed first. Every client does it
/// alike (`apps/cases/removals.json`).
/// </summary>
public sealed class ComponentRemoval
{
    private readonly bool _nodes;
    private readonly Func<string, string> _label;

    public JsonArray Ops { get; }
    /// <summary>The groups left without members, which go with it.</summary>
    public IReadOnlyList<string> Emptied { get; }
    /// <summary>The groups that go on without it.</summary>
    public IReadOnlyList<string> Leaving { get; }
    /// <summary>What still names something that goes, in words; it cannot be deleted while there is any.</summary>
    public IReadOnlyList<string> Places { get; }

    /// <param name="label">What something is called where it is listed; its own name without.</param>
    public ComponentRemoval(string name, string section, JsonElement config, Catalog catalog, Func<string, string>? label = null)
    {
        _label = label ?? (n => n);
        var gone = new HashSet<string> { name };
        var groups = DeviceShape.List(config, "groups").Select(g => (Name: DeviceShape.Text(g, "name"), Was: FieldText.Object(g)))
            .Where(g => g.Name is not null && !(section == "groups" && g.Name == name)).Select(g => (Name: g.Name!, g.Was)).ToList();
        for (bool more = true; more;)
        {
            more = false;
            foreach (var (group, was) in groups)
                if (!gone.Contains(group) && Without(gone, was) is { } value && value["members"] is null) more = gone.Add(group);
        }
        var left = groups.Where(g => !gone.Contains(g.Name)).Select(g => (g.Name, Value: Without(gone, g.Was))).Where(g => g.Value is not null).ToDictionary(g => g.Name, g => g.Value!);
        Emptied = [.. groups.Select(g => g.Name).Where(gone.Contains)];
        Leaving = [.. groups.Select(g => g.Name).Where(left.ContainsKey)];
        Places = [.. Find(gone, config, catalog, _label)];
        Ops = [ComponentChange.Op("remove", section, name)];
        foreach (var (group, _) in groups)
            if (gone.Contains(group)) Ops.Add(ComponentChange.Op("remove", "groups", group));
            else if (left.TryGetValue(group, out var value)) Ops.Add(ComponentChange.Op("upsert", "groups", group, value));
        _nodes = section == "subscriptions";
    }

    /// <summary>What is asked before.</summary>
    public string Says => Places.Count > 0 ? Empty + Say("remove_first", "places", string.Join(L.Get("ListSeparator"), Places))
        : (_nodes ? Words.Text(TextTable.Message, "remove_nodes") : "") + Empty + Groups("remove_leaves", Leaving);

    /// <summary>What it says of the groups that go with it; empty when none does.</summary>
    public string Empty => Groups("remove_empty", Emptied);

    private string Groups(string key, IReadOnlyList<string> names) => names.Count == 0 ? "" : Say(key, "groups", string.Join(L.Get("QuotedListSeparator"), names.Select(_label)));
    private static string Say(string key, string name, string value) => Words.Text(TextTable.Message, key, new Dictionary<string, string> { [name] = value });

    /// <summary>A group without what is `gone` among its members, after them and as the one used first; null when it has none of it.</summary>
    private static JsonObject? Without(HashSet<string> gone, JsonObject group)
    {
        bool Hit(JsonNode? v) => gone.Contains(FieldText.Text(v is JsonObject o ? o["subscription"] : v));
        var next = (JsonObject)group.DeepClone();
        if (next["members"] is not JsonArray list || list.RemoveAll(Hit) == 0) return null;
        if (list.Count == 0) next.Remove("members");
        string first = FieldText.Text(next["default"]);
        var members = next["members"] as JsonArray ?? [];
        // It may be one of the nodes of a subscription still among the members.
        bool stays = members.Any(m => m is not JsonObject && FieldText.Text(m) == first) || members.Any(m => m is JsonObject) && !gone.Any(g => first == g || first.StartsWith(g + "/", StringComparison.Ordinal));
        if (!stays) next.Remove("default");
        return next;
    }

    private static IEnumerable<string> Find(HashSet<string> gone, JsonElement config, Catalog catalog, Func<string, string> label)
    {
        string? Gone(JsonElement? c, string key) => DeviceShape.Text(c, key) is { } to && gone.Contains(to) ? label(to) : null;
        int i = 0;
        foreach (var rule in DeviceShape.List(config, "rules"))
        {
            i++;
            if (Gone(rule, "to") is not { } to) continue;
            string? name = DeviceShape.Text(rule, "name");
            yield return Words.Text(TextTable.Message, name is null ? "remove_rule" : "remove_rule/named", new Dictionary<string, string> { ["n"] = $"{i}", ["name"] = name ?? "", ["to"] = to });
        }
        if (Gone(config, "final") is { } final) yield return Say("remove_final", "to", final);
        foreach (string section in new[] { "nodes", "endpoints", "subscriptions", "rule_sets", "dns.servers" })
            foreach (var c in section == "dns.servers" ? DeviceShape.List(DeviceShape.Get(config, "dns"), "servers") : DeviceShape.List(config, section))
            {
                if (DeviceShape.Text(c, "name") is not { } name || gone.Contains(name)) continue;
                foreach (var (key, title) in ComponentChange.Detours(c, section, catalog))
                    if (Gone(c, key) is { } to) yield return Words.Text(TextTable.Message, "remove_field", new Dictionary<string, string> { ["name"] = name, ["field"] = title, ["to"] = to });
            }
    }
}
