using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// What a provider gave, as the file will have it once the configuration is the user's own: the
/// configuration in effect without what lies on top of it for a while. The first change is made
/// to this, and sent with the takeover: afterwards groups name the subscription instead of its
/// nodes, and a change made to the nodes no longer fits.
/// </summary>
public static class Provided
{
    public static ConfigView In(ConfigView view)
    {
        var config = FieldText.Object(view.Config);
        foreach (var op in view.Overlays.Reverse().SelectMany(o => o.Ops.ValueKind == JsonValueKind.Array ? o.Ops.EnumerateArray().Reverse() : [])) Undo(config, op);
        return view with { File = view.File with { Config = JsonSerializer.SerializeToElement(config) } };
    }

    /// <summary>Takes a temporary change back. What it hid is not known, only where it was: nothing can be kept in its place.</summary>
    private static void Undo(JsonObject config, JsonElement op)
    {
        string section = DeviceShape.Text(op, "section") ?? "", kind = DeviceShape.Text(op, "op") ?? "";
        if (section == "rules" && kind is "insert_rule" or "replace_rule" or "remove_rule")
        {
            if (config["rules"] is not JsonArray rules) config["rules"] = rules = [];
            var value = DeviceShape.Get(op, "value") is { } v ? JsonNode.Parse(v.GetRawText()) : null;
            int at = kind != "remove_rule" ? rules.ToList().FindIndex(r => JsonNode.DeepEquals(r, value)) : DeviceShape.Get(op, "rule") is { ValueKind: JsonValueKind.Number } n ? n.GetInt32() : -1;
            if (at < 0 || at > rules.Count) config.Remove("rules");
            else if (kind == "insert_rule") rules.RemoveAt(at);
            else if (kind == "replace_rule") rules[at] = null;
            else rules.Insert(at, null);
        }
        else if (DeviceShape.Text(op, "name") is { } name)
        {
            string now = DeviceShape.Text(op, "to") ?? name;
            (config[section] as JsonArray)?.RemoveAll(c => FieldText.Text(c?["name"]) == now);
        }
    }
}
