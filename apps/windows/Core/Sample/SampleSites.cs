using System.Text.Json.Nodes;

namespace Rivulet;

/// <summary>What the sample's sites call themselves, as the kernel has it once it read their pages.</summary>
internal static class SampleSites
{
    public static readonly IReadOnlyDictionary<string, string> Names = new Dictionary<string, string>
    {
        ["youtube.com"] = "YouTube", ["netflix.com"] = "Netflix", ["github.com"] = "GitHub", ["google.com"] = "Google", ["discord.com"] = "Discord", ["bilibili.com"] = "哔哩哔哩",
        ["apple.com"] = "Apple", ["qq.com"] = "微信", ["telegram.org"] = "Telegram", ["openai.com"] = "OpenAI",
    };

    /// <summary>
    /// Puts the names into recorded answers, which have domains only: beside the key of what was
    /// measured of a site, and beside a site named as a cause.
    /// </summary>
    public static T Name<T>(T answers) where T : JsonNode
    {
        switch (answers)
        {
            case JsonArray list:
                foreach (var item in list) if (item is not null) Name(item);
                break;
            case JsonObject o:
                foreach (var (_, value) in o.ToList()) if (value is not null) Name(value);
                string? domain = o["key"] is JsonObject key && Text(key["kind"]) == "domain" ? Text(key["name"]) : Text(o["service"]);
                if (domain is not null && Names.TryGetValue(domain, out string? name)) o["site_name"] = name;
                break;
        }
        return answers;
    }

    private static string? Text(JsonNode? node) => node is JsonValue v && v.TryGetValue(out string? text) ? text : null;
}
