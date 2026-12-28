using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>What the sample kernel makes of changes to its configuration.</summary>
internal static class SampleConfig
{
    /// <summary>The recording names its rule sets only, and has a stand-in for the file's text.</summary>
    public static void Fill(JsonObject answers)
    {
        var view = answers["config.get"]!;
        foreach (var config in new[] { view["config"]!, view["file"]!["config"]! })
            foreach (var set in config["rule_sets"]?.AsArray() ?? [])
            {
                string name = set!["name"]!.GetValue<string>();
                (set["type"], set["format"], set["url"]) = ("remote", "binary", $"https://example.com/rules/{name}.srs");
            }
        view["file"]!.AsObject().Remove("text");
        view["file"]!["text"] = Text(answers, view["file"]!["config"]!);
    }

    internal static string Text(JsonNode config) => Text([], config);

    internal static string Text(JsonObject answers, JsonNode config)
    {
        var o = config.DeepClone().AsObject();
        foreach (string empty in o.Where(p => p.Value is null).Select(p => p.Key).ToList()) o.Remove(empty);
        string text = "// 示例配置\n" + SampleRules.Written(answers, o, ConfigText.Pretty);
        SampleRules.Remember(answers, text);
        return text;
    }

    /// <summary>The same configuration, supplied by a provider.</summary>
    public static void Supply(JsonObject answers)
    {
        var file = answers["config.get"]!["file"]!;
        answers[Theirs] = answers["config.get"]!["config"]!.DeepClone();
        WithoutTemporary(answers, answers[Theirs]!);
        file["config"] = JsonNode.Parse(Address("https://sub.example.com/config?token=REPLACE_ME"));
        file["text"] = Text(answers, file["config"]!);
        answers["managed.status"] = Status(file["config"]!);
    }

    /// <summary>The user's subscription refused, alone or before one that is nearly used up and one whose provider says nothing of it.</summary>
    public static void Refuse(JsonObject answers, bool several)
    {
        if (several)
        {
            var file = answers["config.get"]!["file"]!["config"]!.DeepClone();
            foreach (string name in new[] { "shop", "office" }) file["subscriptions"]!.AsArray().Add((JsonNode)new JsonObject { ["name"] = name, ["type"] = "remote", ["url"] = $"https://{name}.example.com/sub?token=REPLACE_ME" });
            Replace(answers, Text(answers, file));
        }
        foreach (var status in answers["subscription.list"]!.AsArray())
            switch (FieldText.Text(status!["name"]))
            {
                case "shop": status["userinfo"] = JsonSerializer.SerializeToNode(new UserInfo { Download = 95UL << 30, Total = 100UL << 30, Expire = Clock.Now / 1000 + 4 * 86_400 }, Wire.Options); break;
                case "office": (status["updated_ms"], status["checked_ms"]) = (Clock.Now - 3 * 3_600_000, Clock.Now - 3 * 3_600_000); break;
                default: Refused(status); break;
            }
    }

    /// <summary>Its provider does not take the address any more.</summary>
    public static void Refused(JsonNode status)
    {
        (status["category"], status["code"], status["error"], status["params"]) = (RuleSetErrorKind.Http.Name(), ReasonCode.DownloadRefused.Name(), "HTTP 401", new JsonObject { ["status"] = 401 });
        (status["updated_ms"], status["checked_ms"]) = (Clock.Now - 5 * 86_400_000, Clock.Now);
    }

    /// <summary>What a provider supplies to a scene that has its own; the others get <see cref="Airport"/>.</summary>
    public const string Theirs = "sample.supplied";

    public static string Address(string url) => new JsonObject { ["managed"] = new JsonObject { ["url"] = url } }.ToJsonString();

    /// <summary>What a provider says of a subscription that ends in so many days.</summary>
    public static UserInfo Plan(int days) => new() { Download = 61UL << 30, Upload = 3UL << 30, Total = 200UL << 30, Expire = (ulong)((long)(Clock.Now / 1000) + days * 86_400) };

    /// <summary>How a file is supplied; null when it is the user's own.</summary>
    public static JsonNode? Status(JsonNode file, ulong age = 3_600_000) => FieldText.Text(file["managed"]?["url"]) is not { Length: > 0 } url ? null
        : JsonSerializer.SerializeToNode(new ManagedStatus
        {
            Source = $"https://{ImportPlan.Host(url)}", Name = "示例机场", Userinfo = Plan(40), ExpiringMs = 3 * 86_400_000, UpdateIntervalMs = 12 * 3_600_000,
            Format = ConfigImportFormat.Clash, CheckedAtMs = Clock.Now - age, UpdatedAtMs = Clock.Now - age,
        }, Wire.Options);

    /// <summary>A provider's configuration, as a kernel makes one of it.</summary>
    public static JsonObject Airport()
    {
        string[] nodes = ["香港 01", "香港 02", "日本 01", "日本 02", "新加坡 01", "美国 01", "美国 02"];
        static JsonObject Group(string name, string type, params string[] members) => new() { ["name"] = name, ["type"] = type, ["members"] = new JsonArray([.. members.Select(m => (JsonNode)m)]) };
        static JsonObject To(string to, string key, params string[] values) => new() { [key] = new JsonArray([.. values.Select(v => (JsonNode)v)]), ["to"] = to };
        return new()
        {
            ["nodes"] = new JsonArray([.. nodes.Select((n, i) => new JsonObject { ["name"] = n, ["type"] = "shadowsocks", ["server"] = $"n{i + 1}.example.net:8388", ["method"] = "aes-128-gcm", ["password"] = "sample" })]),
            ["groups"] = new JsonArray(Group(Words.PickGroup, "selector", [Words.AutoGroup, .. nodes]), Group(Words.AutoGroup, "urltest", nodes), Group("流媒体", "selector", Words.PickGroup, "新加坡 01", "美国 01")),
            ["rules"] = new JsonArray(
                To("流媒体", "domain_suffix", "netflix.com", "nflxvideo.net"), To("流媒体", "domain_suffix", "youtube.com", "googlevideo.com"), To(Words.PickGroup, "domain_suffix", "github.com", "githubusercontent.com"),
                To(Words.PickGroup, "domain_keyword", "google"), To("direct", "domain_suffix", "example.cn"), To("block", "domain_suffix", "ads.example.com"), To("direct", "ip_cidr", "192.168.0.0/16", "10.0.0.0/8")),
            ["final"] = Words.PickGroup,
        };
    }

    /// <param name="patch">Changes made with it.</param>
    public static void TakeOver(JsonObject answers, string? patch)
    {
        var view = answers["config.get"]!;
        view["file"]!["config"] = view["config"]!.DeepClone();
        view["file"]!["config"]!.AsObject().Remove("managed");
        WithoutTemporary(answers, view["file"]!["config"]!);
        answers.Remove("managed.status");
        Write(answers, patch ?? "[]");
    }

    /// <summary>The temporary rules stay on top of a file, not in it.</summary>
    private static void WithoutTemporary(JsonObject answers, JsonNode config)
    {
        foreach (var value in answers["overlay.list"]!.AsArray().SelectMany(o => o!["ops"]!.AsArray()).Select(op => op!["value"]))
            config["rules"]!.AsArray().RemoveAll(r => JsonNode.DeepEquals(r, value));
    }

    /// <summary>What a file has of its provider: the rest is this device's.</summary>
    private static readonly string[] Routing = ["nodes", "groups", "rules", "final"];

    /// <summary>What its provider gives now.</summary>
    private static JsonNode Given(JsonObject answers) => answers[Theirs]?.DeepClone() ?? Airport();

    /// <summary>Whether the file routes just as its provider has it.</summary>
    public static bool RoutesAsGiven(JsonObject answers)
    {
        var (file, given) = (answers["config.get"]!["file"]!["config"]!, Given(answers));
        return Routing.All(section => JsonNode.DeepEquals(file[section], given[section]));
    }

    /// <summary>The file follows its provider again; the endpoints beside it stay.</summary>
    public static void HandBack(JsonObject answers, string url)
    {
        var file = JsonNode.Parse(Address(url))!;
        if (answers["config.get"]!["file"]!["config"]!["endpoints"] is { } own) file["endpoints"] = own.DeepClone();
        Replace(answers, Text(answers, file));
    }

    /// <summary>What the history keeps of a new version.</summary>
    public static JsonNode Version(JsonNode was, JsonNode now, ulong generation, HistorySource source, string actor)
    {
        bool Differs(string section) => !JsonNode.DeepEquals(was[section], now[section]);
        var items = new List<HistoryChange>();
        foreach (var (section, kind) in new[] { ("nodes", HistoryKind.Node), ("groups", HistoryKind.Group), ("endpoints", HistoryKind.Endpoint), ("rule_sets", HistoryKind.RuleSet) })
        {
            Dictionary<string, JsonNode> Named(JsonNode config) => (config[section]?.AsArray() ?? []).ToDictionary(c => c!["name"]!.GetValue<string>(), c => c!);
            Dictionary<string, JsonNode> before = Named(was), after = Named(now);
            var changed = before.Keys.Union(after.Keys).Where(n => !JsonNode.DeepEquals(before.GetValueOrDefault(n), after.GetValueOrDefault(n)));
            foreach (var names in changed.GroupBy(n => !before.ContainsKey(n) ? HistoryVerb.Added : after.ContainsKey(n) ? HistoryVerb.Modified : HistoryVerb.Removed))
                items.Add(new() { Kind = kind, Change = names.Key, Count = (ulong)names.Count(), Names = [.. names.Take(8)] });
        }
        return JsonSerializer.SerializeToNode(new HistoryEntry
        {
            Actor = actor, AppliedAtMs = Clock.Now, Source = source, Generation = generation,
            Changes = new()
            {
                Items = items, DnsRulesChanged = false, DnsSettingsChanged = Differs("dns"), RouteRulesChanged = Differs("rules"), RouteSettingsChanged = Differs("final"),
                SubscriptionsChanged = Differs("subscriptions"), LatencyTestChanged = false, ControlChanged = false, RulesMoved = false,
            },
        }, Wire.Options)!;
    }

    /// <summary>Changes a configuration as a patch asks: the operations the app sends.</summary>
    public static void Patch(JsonNode config, JsonNode ops)
    {
        foreach (var op in ops.AsArray())
        {
            string section = op!["section"]!.GetValue<string>(), kind = op["op"]!.GetValue<string>();
            if (kind == "set") config[section] = op["value"]!.DeepClone();
            if (kind == "remove" && config[section]?.AsArray() is { } from) from.RemoveAll(v => v!["name"]!.GetValue<string>() == op["name"]!.GetValue<string>());
            if (kind == "rename") Rename(config, section, op["name"]!.GetValue<string>(), op["to"]!.GetValue<string>());
            if (kind == "upsert")
            {
                var list = config[section]?.AsArray() ?? (config[section] = new JsonArray()).AsArray();
                var old = list.FirstOrDefault(v => v!["name"]!.GetValue<string>() == op["name"]!.GetValue<string>());
                if (old is null) list.Add(op["value"]!.DeepClone()); else list[list.IndexOf(old)] = op["value"]!.DeepClone();
            }
            if (section != "rules" || kind == "set") continue;
            var rules = config["rules"]?.AsArray() ?? (config["rules"] = new JsonArray()).AsArray();
            int? At(string name) => op![name]?.GetValue<int>();
            if (At("rule") is { } gone) rules.RemoveAt(gone);
            if (op!["value"] is { } value) rules.Insert(At("rule") ?? At("before") ?? At("after") + 1 ?? rules.Count, value.DeepClone());
        }
    }

    private static void Rename(JsonNode config, string section, string from, string to)
    {
        foreach (var c in config[section]!.AsArray()) if (FieldText.Text(c!["name"]) == from) c["name"] = to;
        void Visit(JsonNode? node)
        {
            if (node is JsonArray list) foreach (var item in list) Visit(item);
            if (node is not JsonObject o) return;
            foreach (string key in o.Select(p => p.Key).ToList())
                if (key == "members" && o[key] is JsonArray names)
                {
                    for (int i = 0; i < names.Count; i++)
                        if (names[i] is JsonObject s) { if (FieldText.Text(s["subscription"]) == from) s["subscription"] = to; }
                        else if (FieldText.Text(names[i]) == from) names[i] = to;
                }
                else if (key is "default" or "to" or "final" or "detour" or "download_detour" && o[key] is JsonValue && FieldText.Text(o[key]) == from) o[key] = to;
                else Visit(o[key]);
        }
        Visit(config);
    }

    /// <summary>The picks by group whose member is missing: like the kernel's, they come back with it.</summary>
    private static JsonObject Missing(JsonObject answers) => (answers["picks.missing"] ??= new JsonObject()).AsObject();

    public static void Pick(JsonObject answers, string group, string member)
    {
        answers["state.get"]!["selectors"]![group] = member;
        Missing(answers).Remove(group);
    }

    /// <summary>What is kept by name follows a patch's renames; `back` when the patch ends.</summary>
    public static void Carry(JsonObject answers, JsonNode ops, bool back = false)
    {
        var state = answers["state.get"]!;
        var renames = ops.AsArray().Where(op => op!["op"]!.GetValue<string>() == "rename").Select(op => (From: op!["name"]!.GetValue<string>(), To: op["to"]!.GetValue<string>()));
        foreach (var (name, other) in back ? renames.Reverse() : renames)
        {
            var (from, to) = back ? (other, name) : (name, other);
            // A subscription's nodes have its name in front.
            string Now(string n) => n == from ? to : n.StartsWith(from + "/", StringComparison.Ordinal) ? to + n[from.Length..] : n;
            JsonObject Picks(JsonNode picks) => new(picks.AsObject().Select(p => KeyValuePair.Create(Now(p.Key), (JsonNode?)Now(FieldText.Text(p.Value)))));
            state["selectors"] = Picks(state["selectors"]!);
            answers["picks.missing"] = Picks(Missing(answers));
            state["groups"] = new JsonObject(state["groups"]!.AsObject().Select(p =>
            {
                var group = p.Value!.DeepClone();
                group["members"] = List(ComponentChange.Texts(group["members"]).Select(Now));
                foreach (string side in new[] { "tcp", "udp" }) if (group[side] is { } member) group[side] = Now(FieldText.Text(member));
                return KeyValuePair.Create(Now(p.Key), (JsonNode?)group);
            }));
            state["subscriptions"] = new JsonObject((state["subscriptions"]?.AsObject() ?? []).Select(p =>
            {
                var nodes = p.Value!.DeepClone();
                foreach (var node in nodes.AsArray()) node!["name"] = Now(FieldText.Text(node["name"]));
                return KeyValuePair.Create(Now(p.Key), (JsonNode?)nodes);
            }));
        }
    }

    private static JsonArray List(IEnumerable<string> names) => new([.. names.Select(n => (JsonNode)n)]);

    /// <summary>A group with these members now; one the kernel did not run yet is new.</summary>
    private static void Hold(JsonNode state, string name, string type, IEnumerable<string> members)
    {
        var group = state["groups"]![name] ??= new JsonObject { ["kind"] = type, ["manual"] = type == "selector", ["in_use"] = false };
        group["members"] = List(members);
    }

    public static void Write(JsonObject answers, string patch)
    {
        var file = answers["config.get"]!["file"]!;
        var ops = JsonNode.Parse(patch)!;
        SampleRules.Follow(answers, file["config"]!, ops);
        Patch(file["config"]!, ops);
        SampleLinks.Tidy(file["config"]!);
        Carry(answers, ops);
        file["text"] = Text(answers, file["config"]!);
        Settle(answers);
    }

    public static void Replace(JsonObject answers, string text)
    {
        var file = answers["config.get"]!["file"]!;
        file["config"] = Read(text);
        file["text"] = text;
        SampleRules.Return(answers, text);
        Settle(answers);
    }

    /// <summary>The temporary changes go on top of the file again, and the groups follow.</summary>
    public static void Settle(JsonObject answers)
    {
        var view = answers["config.get"]!;
        if (view["file"]!["config"]!["managed"] is not null)
        {
            view["config"] = Given(answers);
            // The endpoints beside a subscription are the user's.
            if (view["file"]!["config"]!["endpoints"] is { } own) view["config"]!["endpoints"] = own.DeepClone();
        }
        else if (SampleLinks.Whole(answers) is { } whole) view["config"] = whole;
        else foreach (string section in new[] { "rules", "nodes", "groups", "subscriptions", "endpoints", "rule_sets", "final" })
            if (view["file"]!["config"]![section] is { } value) view["config"]![section] = value.DeepClone();
        foreach (var overlay in answers["overlay.list"]!.AsArray()) Patch(view["config"]!, overlay!["ops"]!);
        Follow(answers);
    }

    /// <summary>The members of the groups as the configuration has them now, and the picks among them.</summary>
    public static void Follow(JsonObject answers)
    {
        var state = answers["state.get"]!;
        var held = (state["groups"] ??= new JsonObject()).AsObject();
        var brought = (state["subscriptions"] ??= new JsonObject()).AsObject();
        var selected = state["selectors"]!.AsObject();
        var missing = Missing(answers);
        var config = answers["config.get"]!["config"]!;
        HashSet<string> Names(string section) => [.. (config[section]?.AsArray() ?? []).Select(c => c!["name"]!.GetValue<string>())];
        var groups = Names("groups");
        var subscriptions = Names("subscriptions");
        foreach (string gone in held.Concat(brought).Select(m => m.Key).Where(k => !groups.Contains(k) && !subscriptions.Contains(k)).Distinct().ToList())
        {
            brought.Remove(gone);
            selected.Remove(gone);
            held.Remove(gone);
            answers["subscription.list"]?.AsArray().RemoveAll(l => FieldText.Text(l!["name"]) == gone);
        }
        List<string> Nodes(string source) => [.. (brought[source]?.AsArray() ?? []).Select(n => FieldText.Text(n!["name"]))];
        foreach (string added in subscriptions.Where(s => !brought.ContainsKey(s)))
        {
            brought[added] = Bring(answers, added);
            Hold(state, added, "selector", Nodes(added));
        }
        foreach (var g in config["groups"]?.AsArray() ?? [])
        {
            var group = g!.AsObject();
            string name = FieldText.Text(group["name"]);
            var rows = new GroupMembers(group, s => [.. Nodes(s).Select(m => Rivulet.Nodes.Short(m, [s]))]);
            var given = rows.Given;
            List<string> all = [.. rows.Rows.SelectMany(r => r.Source is null ? [r.Name] : given[r.Key].Select(n => $"{r.Name}/{n}"))];
            Hold(state, name, group["type"] is { } type ? FieldText.Text(type) : "selector", all);
            if (missing[name] is { } lost && all.Contains(FieldText.Text(lost)))
            {
                Pick(answers, name, FieldText.Text(lost));
                continue;
            }
            if (all.Count == 0 || all.Contains(FieldText.Text(selected[name]))) continue;
            if (missing[name] is null && selected[name] is { } picked) missing[name] = picked.DeepClone();
            selected[name] = FieldText.Text(group["default"]) is { Length: > 0 } first ? first : all[0];
        }
        SampleRules.Lay(answers);
    }

    /// <summary>The nodes a source added to the file has: those its import showed, as the kernel downloads them before the change is in use.</summary>
    private static JsonArray Bring(JsonObject answers, string source)
    {
        // One not in use has only its file.
        if (answers["subscription.list"] is null) return [];
        var nodes = answers["config.import"]!["fragment"]!["nodes"]!.AsArray();
        answers["subscription.list"]!.AsArray().Add(JsonSerializer.SerializeToNode(new SubscriptionStatus { Name = source, Type = RuleSetType.Remote, Nodes = (ulong)nodes.Count, Skipped = [], CheckedMs = Clock.Now, UpdatedMs = Clock.Now }, Wire.Options));
        return new JsonArray([.. nodes.Select(n => (JsonNode)new JsonObject { ["name"] = $"{source}/{FieldText.Text(n!["name"])}", ["protocol"] = FieldText.Text(n!["type"]) })]);
    }

    /// <summary>A configuration's text read, or refused with the place it is wrong at.</summary>
    public static JsonObject Read(string text)
    {
        ConfigDiagnostic wrong;
        try
        {
            if (JsonNode.Parse(text, null, new() { AllowTrailingCommas = true, CommentHandling = JsonCommentHandling.Skip }) is JsonObject o)
            {
                string? final = FieldText.Text(o["final"]) is { Length: > 0 } f ? f : null;
                var names = ComponentChange.Names(o.Deserialize<JsonElement>());
                if (final is null || names.Contains(final)) return o;
                int at = text.IndexOf("\"final\"", StringComparison.Ordinal), start = text.LastIndexOf('\n', at) + 1;
                wrong = new() { Line = (ulong)text.AsSpan(0, at).Count('\n') + 1, Column = (ulong)(text.IndexOf('"', at + 8) - start + 1), Path = "/final", Message = $"no node, group or endpoint is named \"{final}\"" };
            }
            else wrong = new() { Line = 1, Column = 1, Path = "", Message = "expected an object" };
        }
        catch (JsonException e)
        {
            wrong = new() { Line = (ulong)(e.LineNumber ?? 0) + 1, Column = (ulong)(e.BytePositionInLine ?? 0) + 1, Path = "", Message = e.Message.Split(" LineNumber")[0] };
        }
        throw new RpcException(ErrorCode.InvalidConfig, "Invalid configuration", ReasonCode.RpcInvalidConfig, data: Wire.Write(new { diagnostics = new[] { wrong } }));
    }

    /// <summary>What cleaning steps do to the names the recording had before its own steps.</summary>
    public static JsonNode Clean(IReadOnlyList<ProcessStep> steps)
    {
        List<string> names = ["🇭🇰 香港 01", "🇭🇰 香港 02", "🇯🇵 日本 01", "SG 01", "US 01", "US 01", "🇭🇰 香港 03 x2", "🇯🇵 日本 02 x3", "倍率 0.5 US"];
        var effects = new List<ProcessEffect>();
        foreach (var step in steps)
        {
            int before = names.Count;
            List<string> Kept(string include, string exclude) => [.. GroupPick.Passing(names, include, exclude) ?? throw new RpcException(ErrorCode.InvalidParams, "not a regular expression")];
            switch (step)
            {
                case ProcessStep.Include s:
                    names = Kept(s.IncludeValue, "");
                    effects.Add(new ProcessEffect.Include { IncludeValue = (ulong)(before - names.Count) });
                    break;
                case ProcessStep.Exclude s:
                    names = Kept("", s.ExcludeValue);
                    effects.Add(new ProcessEffect.Exclude { ExcludeValue = (ulong)(before - names.Count) });
                    break;
                case ProcessStep.Dedupe:
                    names = [.. names.Distinct()];
                    effects.Add(new ProcessEffect.Dedupe { DedupeValue = (ulong)(before - names.Count) });
                    break;
                case ProcessStep.Rename s:
                    var next = names.Select(n => s.RenameValue.Aggregate(n, (name, r) => System.Text.RegularExpressions.Regex.Replace(name, r.Pattern, r.Replace))).ToList();
                    effects.Add(new ProcessEffect.Rename { RenameValue = new() { Errors = 0, Changed = [.. names.Zip(next).Where(p => p.First != p.Second).Select(p => new NameChange { Before = p.First, After = p.Second })] } });
                    names = next;
                    break;
                case ProcessStep.Sort s:
                    var sorted = s.SortValue == SortOrder.Name ? [.. names.Order(StringComparer.Ordinal)] : names;
                    effects.Add(new ProcessEffect.Sort { SortValue = new() { Order = s.SortValue, Moved = (ulong)names.Zip(sorted).Count(p => p.First != p.Second) } });
                    names = sorted;
                    break;
            }
        }
        return JsonSerializer.SerializeToNode(new SubscriptionPreviewResult { Process = effects }, Wire.Options)!;
    }
}
