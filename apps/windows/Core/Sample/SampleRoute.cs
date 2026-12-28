using System.Net;
using System.Text.Json.Nodes;

namespace Rivulet;

/// <summary>Where the sample's rules send a destination, as `route.explain` tells it: the few conditions the sample uses.</summary>
internal static class SampleRoute
{
    public static JsonObject Explain(string destination, JsonNode state, JsonNode config, bool resolve)
    {
        string host = FlowRow.Split(destination).Host, mode = state["mode"]!.GetValue<string>();
        var events = new JsonArray();
        JsonNode? found = null;
        int index = 0;
        bool named = !IPAddress.TryParse(host, out _), looked = false;
        var record = new JsonObject { ["destination"] = destination, ["mode"] = mode, ["network"] = "tcp" };
        foreach (var rule in config["rules"]!.AsArray())
        {
            string? missed = Missed(rule!, host, mode, "tcp");
            if (named && missed is "ip_is_private" or "ip_cidr")
            {
                events.Add(new JsonObject { ["event"] = "requested", ["rule"] = index, ["need"] = "resolve" });
                looked = true;
                if (!resolve)
                {
                    (record["pending"], record["trace"]) = ("resolve", new JsonObject { ["events"] = events });
                    return record;
                }
            }
            var step = new JsonObject { ["event"] = "rule", ["rule"] = index, ["result"] = missed is null ? "matched" : "missed" };
            if (missed is not null) step["reason"] = missed;
            events.Add(step);
            if (missed is null)
            {
                found = rule;
                break;
            }
            index++;
        }
        if (looked) record["resolution"] = new JsonObject { ["result"] = new JsonObject { ["addresses"] = new JsonArray("203.0.113.10") } };
        var decision = new JsonObject { ["rule"] = found is null ? null : index };
        if (found?["action"] is not null) decision["action"] = new JsonObject { ["reject"] = found["method"]?.DeepClone() ?? "default" };
        else
        {
            string to = (found?["to"] ?? config["final"])!.GetValue<string>();
            decision["action"] = new JsonObject { ["route"] = to };
            string? member = state["selectors"]?[to]?.GetValue<string>();
            record["route"] = new JsonObject { ["chain"] = member is null ? new JsonArray(to) : new JsonArray(to, member), ["outbound"] = member ?? to };
        }
        record["trace"] = new JsonObject { ["decision"] = decision, ["events"] = events };
        return record;
    }

    /// <summary>The place of the rule a connection goes by; null for the default.</summary>
    public static int? Match(JsonNode config, string host, string mode, string network) =>
        (config["rules"]?.AsArray() ?? []).Select((r, i) => Missed(r!, host, mode, network) is null ? i : (int?)null).FirstOrDefault(i => i is not null);

    private static string? Missed(JsonNode rule, string host, string mode, string network)
    {
        bool Holds(JsonNode part) => Missed(part, host, mode, network) is null;
        static IEnumerable<string> Values(JsonNode v) => v is JsonArray list ? list.Select(x => x!.ToString()) : [v.ToString()];
        if (rule["disabled"]?.GetValue<bool>() == true) return "disabled";
        foreach (var (key, value) in rule.AsObject())
        {
            bool met = key switch
            {
                "domain_suffix" => Values(value!).Any(s => host == s || host.EndsWith("." + s, StringComparison.Ordinal)),
                "domain" => Values(value!).Contains(host),
                "domain_keyword" => Values(value!).Any(host.Contains),
                "mode" => Values(value!).Contains(mode),
                "ip_is_private" => IPAddress.TryParse(host, out var ip) && ip.GetAddressBytes() is [10, ..] or [192, 168, ..] or [127, ..],
                "network" => Values(value!).Contains(network),
                "ip_cidr" => IPAddress.TryParse(host, out var address) && Values(value!).Any(r => IPNetwork.TryParse(r, out var range) && range.Contains(address)),
                "any" => value!.AsArray().Any(v => Holds(v!)),
                "all" => value!.AsArray().All(v => Holds(v!)),
                "not" => !Holds(value!),
                // Not known of a destination alone.
                "rule_set" or "protocol" or "port" or "process_name" or "process_path" => false,
                _ => true,
            };
            if (!met) return key;
        }
        return null;
    }
}
