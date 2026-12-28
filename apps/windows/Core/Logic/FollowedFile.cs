using System.Text.Json;
using System.Text.Json.Nodes;

namespace Rivulet;

/// <summary>
/// Changes to the file of a configuration that follows another device's, as patch operations.
/// The file has only what was added here: nodes, endpoints, subscriptions, and for a group of
/// the other device the members and subscriptions to add to it. The rest is the other device's and is
/// not written here.
/// </summary>
public static class FollowedFile
{
    public static bool Follows(JsonElement? file) => DeviceShape.Get(file, "follow") is { ValueKind: JsonValueKind.Object };

    /// <summary>The nodes, endpoints and subscriptions added here.</summary>
    public static IReadOnlySet<string> Added(JsonElement file) =>
        DeviceShape.List(file, "nodes").Concat(DeviceShape.List(file, "endpoints")).Concat(DeviceShape.List(file, "subscriptions")).Select(c => DeviceShape.Text(c, "name")).OfType<string>().ToHashSet();

    private static IEnumerable<string> Groups(JsonElement config) => DeviceShape.List(config, "groups").Select(g => DeviceShape.Text(g, "name")).OfType<string>();

    /// <summary>The groups something added here can be in, and whether the file puts it there: those in effect, and any the other device has no more.</summary>
    /// <param name="key">`members` for a node or endpoint, `subscriptions` for a subscription.</param>
    public static Dictionary<string, bool> MemberOf(string? name, string key, JsonElement file, JsonElement effective)
    {
        var o = Groups(effective).Distinct().ToDictionary(g => g, _ => false);
        foreach (string group in name is null ? [] : Groups(file).Where(g => ComponentChange.Find(file, "groups", g) is { } entry && DeviceShape.List(entry, "members").Any(m => (key == "subscriptions" ? DeviceShape.Text(m, "subscription") : RuleText.Plain(m)) == name))) o[group] = true;
        return o;
    }

    /// <summary>Saves a node or a subscription, new or in place of `original`, and adds it to the groups `memberOf` says.</summary>
    public static JsonArray Save(JsonObject value, string section, string? original, IReadOnlyDictionary<string, bool> memberOf, JsonElement file)
    {
        string name = FieldText.Text(value["name"]);
        // The kernel gives a new name wherever this file uses the old one, before the groups are written.
        return [.. ComponentChange.Put(value, section, original, file), .. Into(file, section == "nodes" ? "members" : "subscriptions", [name], memberOf, m => m == original ? name : m)];
    }

    /// <summary>Takes something out; the kernel takes it out of the groups.</summary>
    public static JsonArray Remove(string name, string section) => [ComponentChange.Op("remove", section, name)];

    /// <summary>The operations that put names into the groups `wanted` says, and take them out of those it says not.</summary>
    /// <param name="now">What an entry is called once the operations before these are applied.</param>
    public static IEnumerable<JsonNode> Into(JsonElement file, string key, IReadOnlyList<string> names, IReadOnlyDictionary<string, bool> wanted, Func<string, string>? now = null)
    {
        foreach (var (group, want) in wanted.OrderBy(w => w.Key, StringComparer.Ordinal))
        {
            var entry = ComponentChange.Find(file, "groups", group) is { } there ? FieldText.Object(there) : new() { ["name"] = group };
            bool source = key == "subscriptions";
            var rows = entry["members"] as JsonArray ?? [];
            int before = rows.Count;
            var present = new HashSet<string>();
            for (int i = rows.Count - 1; i >= 0; i--)
            {
                if (source != (rows[i] is JsonObject)) continue;
                string old = FieldText.Text(source ? rows[i]!["subscription"] : rows[i]);
                string name = now?.Invoke(old) ?? old;
                if (!want && names.Contains(name)) { rows.RemoveAt(i); continue; }
                present.Add(name);
                if (source) rows[i]!["subscription"] = name; else rows[i] = name;
            }
            if (want) foreach (string name in names.Except(present))
                rows.Add(source ? new JsonObject { ["subscription"] = name } : (JsonNode)name);
            if (rows.Count == before) continue;
            if (rows.Count == 0) entry.Remove("members"); else entry["members"] ??= rows;
            yield return ComponentChange.Op("upsert", "groups", group, entry);
        }
    }
}
