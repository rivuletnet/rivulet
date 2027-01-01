using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>A configuration as it is compared: with the nodes its subscriptions bring, by the subscription's name.</summary>
public sealed record ConfigSide(JsonElement Config, Func<string, IReadOnlyList<string>>? Brought = null);

/// <summary>A line of what differs: `多 香港 01、日本 01 等 5 个`, and all of them when some are left out.</summary>
public sealed record DifferenceLine(string Text, string? All = null);

/// <summary>What a configuration has more, less or otherwise than another in one part, by name and never by value: a node carries its password.</summary>
public sealed record ConfigDifference(ConfigPart Part, IReadOnlyList<DifferenceLine> Lines)
{
    private const int Most = 3;

    /// <summary>One thing by its name, with what it says; null for a node a subscription brings, which is known by its name alone.</summary>
    private sealed record Named(string Name, JsonNode? Value);

    /// <param name="from">The one in use.</param>
    /// <param name="to">The one looked at.</param>
    /// <param name="versions">
    /// The two are versions of one configuration. When it became the user's own or the provider's
    /// again between them, its nodes and groups are what they were, only listed in another form.
    /// </param>
    public static IReadOnlyList<ConfigDifference> Of(ConfigSide from, ConfigSide to, bool versions = false)
    {
        var o = new List<ConfigDifference>();
        void Add(ConfigPart part, IReadOnlyList<DifferenceLine>? lines)
        {
            if (lines is not null) o.Add(new(part, lines));
        }
        var (before, after) = (from.Config, to.Config);
        bool followed = DeviceShape.Get(before, "managed") is not null, follows = DeviceShape.Get(after, "managed") is not null;
        if (versions && followed != follows)
        {
            static string Whose(bool provider) => provider ? L.Get("FollowProvider") : Words.Text(TextTable.Message, "profile_own");
            Add(ConfigPart.Rules, [new($"{Whose(followed)} → {Whose(follows)}")]);
        }
        else
        {
            var (old, now) = (Sources(before), Sources(after));
            // One address is one source, followed here and a subscription there.
            Add(ConfigPart.Subscriptions, Between(old.Where(s => !now.Exists(n => Address(n) == Address(s))), now.Where(s => !old.Exists(n => Address(n) == Address(s))), false));
            // The same nodes are listed by one and brought by the other, in an order of its own.
            Add(ConfigPart.Nodes, Between(NodesOf(from), NodesOf(to), ordered: old.Count == 0 && now.Count == 0));
            Add(ConfigPart.Groups, Between(Groups(from), Groups(to)));
            Add(ConfigPart.Rules, Between(Rules(before), Rules(after)));
        }
        Add(ConfigPart.RuleSets, Between(Items(before, "rule_sets"), Items(after, "rule_sets")));
        if (!Same(before, after, "dns")) Add(ConfigPart.Dns, Differs);
        Add(ConfigPart.Endpoints, Between(Items(before, "endpoints"), Items(after, "endpoints")));
        if (!Same(before, after, "final"))
            Add(ConfigPart.Final, DeviceShape.Text(before, "final") is { } was && DeviceShape.Text(after, "final") is { } becomes ? [new($"{Way(before, was)} → {Way(after, becomes)}")] : Differs);
        if (before.EnumerateObject().Concat(after.EnumerateObject()).Any(p => !Known.Contains(p.Name) && !Same(before, after, p.Name))) Add(ConfigPart.Other, Differs);
        return o;
    }

    private static readonly HashSet<string> Known = [.. Enum.GetValues<ConfigPart>().Select(ConfigContents.Key), "$schema"];
    private static IReadOnlyList<DifferenceLine> Differs => [new(Words.Text(TextTable.Message, "compare_differs"))];

    /// <summary>An empty list, which removing the last item leaves behind, says as little as none.</summary>
    private static bool Same(JsonElement a, JsonElement b, string key)
    {
        JsonNode? Said(JsonElement c) => DeviceShape.Get(c, key) is { } v && (v.ValueKind != JsonValueKind.Array || v.GetArrayLength() > 0) ? JsonNode.Parse(v.GetRawText()) : null;
        return JsonNode.DeepEquals(Said(a), Said(b));
    }

    /// <summary>What the second has more, less and otherwise, a line each; null when they are the same.</summary>
    private static List<DifferenceLine>? Between(IEnumerable<Named> from, IEnumerable<Named> to, bool ordered = true)
    {
        // Of several of one name the first goes with the first. In the order they come.
        static List<((string Name, int Copy) Key, JsonNode? Value)> Numbered(List<Named> all)
        {
            var seen = new Dictionary<string, int>();
            return [.. all.Select(n => ((n.Name, seen[n.Name] = seen.GetValueOrDefault(n.Name) + 1), n.Value))];
        }
        var (old, now) = (Numbered([.. from]), Numbered([.. to]));
        var (a, b) = (old.ToDictionary(x => x.Key, x => x.Value), now.Select(x => x.Key).ToHashSet());
        var lines = new List<DifferenceLine>();
        void Add(string key, IEnumerable<((string Name, int Copy) Key, JsonNode? Value)> which)
        {
            var names = which.Select(w => w.Key.Name).ToList();
            if (names.Count == 0) return;
            string Said(string text) => Words.Text(TextTable.Message, key, new Dictionary<string, string> { ["names"] = text });
            string all = string.Join(L.Get("ListSeparator"), names);
            lines.Add(names.Count > Most ? new(Said(L.F("ValueTotal", string.Join(L.Get("ListSeparator"), names.Take(Most)), names.Count)), all) : new(Said(all)));
        }
        Add("compare_more", now.Where(x => !a.ContainsKey(x.Key)));
        Add("compare_less", old.Where(x => !b.Contains(x.Key)));
        Add("compare_other", now.Where(x => x.Value is not null && a.GetValueOrDefault(x.Key) is { } was && !JsonNode.DeepEquals(was, x.Value)));
        if (lines.Count == 0 && ordered && !old.Select(x => x.Key).SequenceEqual(now.Select(x => x.Key))) lines.Add(new(Words.Text(TextTable.Message, "compare_order")));
        return lines.Count == 0 ? null : lines;
    }

    private static IEnumerable<Named> Items(JsonElement config, string key) =>
        DeviceShape.List(config, key).Select(i => new Named(DeviceShape.Text(i, "name") ?? "", JsonNode.Parse(i.GetRawText())));

    /// <summary>Where the nodes come from: its subscriptions, and the address that a followed one follows.</summary>
    private static List<Named> Sources(JsonElement config)
    {
        var o = Items(config, "subscriptions").ToList();
        if (DeviceShape.Get(config, "managed") is { } managed && DeviceShape.Text(managed, "url") is { } url) o.Insert(0, new(ImportPlan.Host(url), new JsonObject { ["url"] = url }));
        return o;
    }

    private static string Address(Named source) => FieldText.Text(source.Value?["url"]) is { Length: > 0 } url ? url : source.Name;

    private static IReadOnlyList<string> Subscriptions(JsonElement config) => [.. DeviceShape.List(config, "subscriptions").Select(s => DeviceShape.Text(s, "name")).OfType<string>().Distinct()];

    /// <summary>What the nodes brought are called: without their subscription's name, unless another is called the same.</summary>
    private static Dictionary<string, string> Called(ConfigSide side)
    {
        var taken = Items(side.Config, "nodes").Select(n => n.Name).ToHashSet();
        var o = new Dictionary<string, string>();
        foreach (string source in Subscriptions(side.Config))
            foreach (string tag in side.Brought?.Invoke(source) ?? [])
                if (!o.ContainsKey(tag)) o[tag] = Nodes.Short(tag, [source]) is var name && taken.Add(name) ? name : tag;
        return o;
    }

    private static IEnumerable<Named> NodesOf(ConfigSide side) => Items(side.Config, "nodes").Concat(Called(side).Values.Select(n => new Named(n, null)));

    /// <summary>The groups with the nodes they have, whichever way the configuration says which.</summary>
    private static IEnumerable<Named> Groups(ConfigSide side)
    {
        var called = Called(side);
        var has = KernelStore.Still(side.Config, Subscriptions(side.Config).ToDictionary(s => s, s => (IReadOnlyList<SubscriptionNode>)[.. (side.Brought?.Invoke(s) ?? []).Select(n => new SubscriptionNode { Name = n, Protocol = "" })])).Groups;
        foreach (var group in Items(side.Config, "groups"))
        {
            // A node of a subscription that a rule goes to by itself stands in a group of its name.
            if (called.ContainsKey(group.Name)) continue;
            var value = group.Value!.AsObject();
            value.Remove("members");
            value["type"] ??= GroupKind.Selector.Name();
            value["members"] = new JsonArray([.. (has.GetValueOrDefault(group.Name)?.Members ?? []).Select(m => (JsonNode)called.GetValueOrDefault(m, m))]);
            yield return new(Nodes.GroupLabel(group.Name), value);
        }
    }

    /// <summary>The rules by what their page calls them.</summary>
    private static IEnumerable<Named> Rules(JsonElement config)
    {
        var sources = Subscriptions(config);
        foreach (var rule in DeviceShape.List(config, "rules"))
        {
            var value = JsonNode.Parse(rule.GetRawText());
            if (value is JsonObject o && DeviceShape.Text(rule, "to") is { } to) o["to"] = Nodes.Short(to, sources);
            yield return new(RuleText.Name(rule) ?? RuleText.Summary(rule, 1), value);
        }
    }

    private static string Way(JsonElement config, string outbound) =>
        DeviceShape.List(config, "groups").Any(g => DeviceShape.Text(g, "name") == outbound) ? Nodes.GroupLabel(outbound) : Nodes.Label(Nodes.Short(outbound, Subscriptions(config)));
}
