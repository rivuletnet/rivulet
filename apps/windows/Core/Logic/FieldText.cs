using System.Text.Json;
using System.Text.Json.Nodes;

namespace Rivulet;

/// <summary>A setting's value as a form shows it, and what the form makes of the text typed for it.</summary>
public static class FieldText
{
    private static readonly char[] Between = [',', '，'];

    /// <summary>A value in words: `是`, `10.0.0.1、10.0.0.2`.</summary>
    public static string Of(JsonElement v) => v.ValueKind switch
    {
        JsonValueKind.True => L.Get("Yes"),
        JsonValueKind.False => L.Get("No"),
        JsonValueKind.Array => v.GetArrayLength() == 0 ? L.Get("None") : string.Join(L.Get("ListSeparator"), v.EnumerateArray().Select(Of)),
        _ => RuleText.Plain(v),
    };

    public static string Text(JsonNode? v) => v is null ? "" : v.GetValueKind() == JsonValueKind.String ? v.GetValue<string>() : v.ToJsonString();
    public static string List(JsonNode? v) => v is JsonArray a ? string.Join(", ", a.Select(Text)) : Text(v);

    /// <summary>The value of a field's text; null leaves the field out.</summary>
    public static JsonNode? Parse(Catalog.InputKind kind, string text)
    {
        string t = text.Trim();
        if (t.Length == 0) return null;
        switch (kind)
        {
            // What is no number stays as typed, for the form to point at.
            case Catalog.InputKind.Number: return long.TryParse(t, out long n) ? n : t;
            case Catalog.InputKind.List:
                var items = t.Split(Between, StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries);
                return items.Length == 0 ? null : new JsonArray([.. items.Select(i => (JsonNode)i)]);
            case Catalog.InputKind.Numbers:
                string[] parts = t.Split([.. Between, ' '], StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries);
                return parts.Length > 0 && parts.All(p => long.TryParse(p, out _)) ? new JsonArray([.. parts.Select(p => (JsonNode)long.Parse(p))]) : t;
            case Catalog.InputKind.Json: return JsonNode.Parse(t);
            default: return text;
        }
    }

    public static bool Empty(JsonNode? v) => v is null || v.GetValueKind() == JsonValueKind.String && v.GetValue<string>().Trim().Length == 0 || v is JsonArray { Count: 0 };

    public static JsonObject Object(JsonElement? v) => v is { ValueKind: JsonValueKind.Object } o ? JsonNode.Parse(o.GetRawText())!.AsObject() : [];
}
