using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// Rules as people have them, with what their author wrote around them. The comments are in the
/// file's text and go with the rules as the kernel keeps them, so that a text put back brings
/// them back.
/// </summary>
internal static class SampleRules
{
    /// <summary>What the scenes are called: `rules-usual`, a handful, three of which stand together under a title; `-bare`, the same
    /// without a comment or a blank line; `-notes`, comments over, under, between and beside the rules; `-explained`, sentences
    /// over most rules, with commands in them, and few matches but the default's; `-temporary`, the usual ones
    /// with one for a while; `-many`, three hundred.</summary>
    public const string Scene = "rules-";

    /// <summary>What was written around a rule.</summary>
    /// <param name="Parted">Begins a block.</param>
    private sealed record Note(string? Above = null, string? Below = null, string? Beside = null, bool Parted = false);

    private sealed record Line(string Rule, ulong Hits = 0, ulong? Ago = null, Note? Note = null);

    // By what the rule is; what the file's texts had; how often each rule matched.
    private const string Notes = "sample.notes", Texts = "sample.texts", Counts = "sample.counts";
    private const ulong Day = 1440;

    private static readonly Line[] Usual =
    [
        new("""{"mode":["direct"],"to":"direct"}""", 1_208, 2 * Day),
        new("""{"network":["icmp"],"to":"direct"}""", 386, 14),
        new("""{"rule_set":["cn","games"],"not":{"mode":["global"]},"to":"direct"}""", 9_532, 0, new("国内直连", Parted: true)),
        new("""{"name":"公司网站","domain_suffix":["example.com","example.org"],"to":"direct"}""", 2_917, 3),
        new("""{"rule_set":["cn-ip"],"to":"direct"}""", 4_120, 1),
        new("""{"protocol":["quic"],"action":"reject"}""", 611, 6, new(Parted: true)),
        new("""{"network":["udp"],"to":"udp"}""", 1_734, 0),
    ];

    private static readonly Line[] Noted =
    [
        new("""{"ip_is_private":true,"to":"direct"}""", 386, 1, new("局域网和本机，不走代理")),
        new("""{"domain_suffix":["printer.example.net"],"to":"direct"}""", 27, 2 * Day, new(Beside: "打印机")),
        new("""{"rule_set":["ads"],"action":"reject"}""", 2_917, 0, new("广告", Parted: true)),
        new("""{"name":"统计","domain_keyword":["tracker"],"action":"reject"}""", 52, 95, new(Beside: "误伤过天气图标")),
        new("""{"rule_set":["cn"],"to":"direct"}""", 9_532, 0, new("国内：域名在前，IP 在后，顺序不要换，换了会让所有没匹配到域名的连接先去解析一次", Parted: true)),
        new("""{"rule_set":["cn-ip"],"to":"direct"}""", 4_120, 1),
        new("""{"any":[{"domain_suffix":["corp.example.com"]},{"ip_cidr":["10.20.0.0/16"]}],"to":"wg"}""", 418, 6, new("公司，要先连 VPN")),
        new("""{"domain_suffix":["wiki.example.net"],"to":"wg"}""", 88, 20, new(Below: "以上每月看一次")),
        new("""{"network":["udp"],"to":"udp"}""", 1_734, 0, new(Parted: true)),
    ];

    private static readonly Line[] Explained =
    [
        new("""{"mode":["direct"],"to":"direct"}""", Note: new("`rivulet mode direct` 时全部直连")),
        new("""{"network":["icmp"],"to":"direct"}""", Note: new("ping 走代理测不出真实延迟", Parted: true)),
        new("""{"rule_set":["cn","games"],"not":{"mode":["global"]},"to":"direct"}""", 42, 0, new("常用的国内网站直连。`rivulet mode global` 时跳过这两条，其余照常", Parted: true)),
        new("""{"name":"公司网站","domain_suffix":["example.com","example.org"],"to":"direct"}"""),
        new("""{"rule_set":["cn-ip"],"to":"direct"}""", 5, 7, new("只看没有域名的连接。有域名的不为这条规则去解析，要不然每次打开网页都会先等一次 DNS；想知道某个网站走了哪条，用 `rivulet why www.example.com` 查，改完再用 `rivulet check` 看一遍有没有写错，没有问题才保存", Parted: true)),
        new("""{"protocol":["quic"],"action":"reject"}""", 611, 2, new(Beside: "视频卡的时候先 `rivulet rules disable quic` 试试", Parted: true)),
        new("""{"network":["udp"],"to":"udp"}""", 2, 15, new(Below: "以上两条每月看一次")),
        new("""{"name":"论文","domain_suffix":["papers.example.net"],"to":"hk-naive"}""", 1_734, 95),
    ];

    private static readonly Line Temporary = new("""{"name":"下载走直连","domain_suffix":["cdn.example.org"],"to":"direct"}""", 12, 5);

    private static IEnumerable<Line> Many()
    {
        string[] topics = ["视频", "音乐", "论文", "代码", "地图", "购物", "新闻", "天气", "图床", "论坛"], ways = ["proxy", "direct", "hk-naive", "sg-naive", "udp"];
        for (int i = 0; i < 300; i++)
        {
            string topic = topics[i % topics.Length], name = i % 3 == 0 ? "" : $"\"name\":\"{topic} {i / topics.Length + 1}\",";
            yield return new($$"""{{{name}}"{{(i % 5 == 0 ? "domain" : "domain_suffix")}}":["site{{i}}.example.net"],"to":"{{ways[i % ways.Length]}}"}""",
                (ulong)(i * 37 % 900), i * 37 % 900 == 0 ? null : (ulong)(i * i) * 3, i % 25 == 0 && i > 0 ? new(topic + "一类", Parted: true) : i % 7 == 0 ? new(Beside: topic + "的镜像，主站慢时用") : null);
        }
    }

    private static readonly JsonSerializerOptions Compact = new() { Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping };

    /// <summary>What makes a rule the same one for its count and its comment.</summary>
    private static string Content(JsonNode rule)
    {
        var o = rule.DeepClone().AsObject();
        o.Remove("name");
        o.Remove("disabled");
        return new JsonObject(o.OrderBy(p => p.Key, StringComparer.Ordinal).Select(p => KeyValuePair.Create(p.Key, p.Value?.DeepClone()))).ToJsonString(Compact);
    }

    private static Note Of(JsonObject answers, JsonNode rule) => answers[Notes]![Content(rule)].Deserialize<Note>() ?? new();
    private static JsonArray Rules(JsonNode config) => config["rules"]?.AsArray() ?? [];

    /// <summary>Puts a scene's rules in effect.</summary>
    public static void Fill(JsonObject answers, string scene)
    {
        Line[] lines = scene[Scene.Length..] switch
        {
            "bare" => [.. Usual.Select(l => l with { Note = null })], "notes" => Noted, "explained" => Explained, "many" => [.. Many()], _ => Usual,
        };
        bool temporary = scene.EndsWith("temporary", StringComparison.Ordinal) || scene.EndsWith("many", StringComparison.Ordinal);
        var view = answers["config.get"]!;
        var file = view["file"]!["config"]!;
        (answers[Notes], answers[Texts], answers[Counts]) = (new JsonObject(), new JsonObject(), new JsonObject());
        file["rules"] = new JsonArray([.. lines.Select(l => JsonNode.Parse(l.Rule))]);
        foreach (var line in lines.Append(Temporary))
        {
            string key = Content(JsonNode.Parse(line.Rule)!);
            if (line.Note is { } note) answers[Notes]![key] = JsonSerializer.SerializeToNode(note);
            answers[Counts]![key] = JsonSerializer.SerializeToNode(new HitCount { Hits = line.Hits, LastHitMs = line.Ago is { } ago ? Clock.Now - ago * 60_000 - 9_000 : null, SinceMs = Clock.Now - 200 * Day * 60_000 }, Wire.Options);
        }
        var sets = Sets();
        answers["rule_set.list"] = JsonSerializer.SerializeToNode(sets, Wire.Options);
        file["rule_sets"] = new JsonArray([.. sets.Select(s => s.Type == RuleSetType.Local ? new JsonObject { ["name"] = s.Name, ["type"] = "local", ["format"] = s.Format, ["path"] = s.Source }
            : new JsonObject { ["name"] = s.Name, ["type"] = "remote", ["format"] = s.Format, ["url"] = s.Source, ["update_interval"] = "24h" })]);
        answers["overlay.list"] = temporary ? new JsonArray(JsonSerializer.SerializeToNode(new Overlay
        {
            Id = 3, Actor = KernelStore.Actor, Note = "下载走直连", CreatedAtMs = Clock.Now - 8 * 60_000, ExpiresAtMs = Clock.Now + 52 * 60_000, Requires = [],
            Ops = JsonDocument.Parse($$"""[{"op":"insert_rule","section":"rules","before":5,"value":{{Temporary.Rule}}}]""").RootElement,
        }, Wire.Options)) : new JsonArray();
        view["overlays"] = answers["overlay.list"]!.DeepClone();
        view["file"]!["text"] = SampleConfig.Text(answers, file);
        SampleConfig.Settle(answers);
    }

    private static RuleSetStatus[] Sets()
    {
        ulong now = Clock.Now;
        RuleSetStatus Set(string name, ulong updated, ulong domains = 0, ulong addresses = 0, bool local = false, bool failed = false) => new()
        {
            Name = name, Type = local ? RuleSetType.Local : RuleSetType.Remote, Format = local ? "source" : "binary", Source = local ? $"rules/{name}.json" : $"https://example.com/rules/{name}.srs", Entries = 1,
            Items = new() { Domain = 0, DomainKeyword = 0, DomainRegex = 0, DomainSuffix = domains, IpCidr = addresses, SourceIpCidr = 0 }, UpdatedAtMs = now - updated * 60_000,
            CheckedAtMs = local ? null : now - 3_600_000, NextUpdateMs = local ? null : now + 20 * 3_600_000, Result = local ? null : failed ? RuleSetResult.Failed : RuleSetResult.Updated,
            Category = failed ? RuleSetErrorKind.Connect : null, Code = failed ? ReasonCode.DownloadConnect : null, Error = failed ? "connect: connection refused" : null,
        };
        return [Set("cn", 180, 12_480), Set("cn-ip", 180, addresses: 8_612), Set("games", 3 * Day, 640), Set("ads", 2 * Day, 84_635, failed: true), Set("lan", 9 * Day, addresses: 5, local: true)];
    }

    /// <summary>The file's text with what is written around its rules.</summary>
    public static string Written(JsonObject answers, JsonNode config, Func<JsonNode, string> pretty)
    {
        if (answers[Notes] is null || Rules(config) is not { Count: > 0 } rules) return pretty(config);
        var marked = config.DeepClone();
        marked["rules"] = new JsonArray([.. rules.Select((_, i) => (JsonNode)$"@@{i}@@")]);
        var lines = pretty(marked).Split('\n').SelectMany(line =>
        {
            int from = line.IndexOf("\"@@", StringComparison.Ordinal), to = line.LastIndexOf("@@\"", StringComparison.Ordinal);
            if (from < 0 || to <= from) return [line];
            var rule = rules[int.Parse(line[(from + 3)..to], System.Globalization.CultureInfo.InvariantCulture)]!;
            var note = Of(answers, rule);
            string pad = line[..from];
            IEnumerable<string> Said(string? text) => text is null ? [] : text.Split('\n').Select(t => $"{pad}// {t}");
            return (IEnumerable<string>)[.. note.Parted ? new[] { "" } : [], .. Said(note.Above), $"{pad}{rule.ToJsonString(Compact)}{line[(to + 3)..]}{(note.Beside is { } beside ? " // " + beside.Replace('\n', ' ') : "")}", .. Said(note.Below)];
        });
        return string.Join('\n', lines);
    }

    /// <summary>Keeps which comments a text has.</summary>
    public static void Remember(JsonObject answers, string text)
    {
        if (answers[Notes] is { } notes) answers[Texts]![ConfigText.Digest(text)] = notes.DeepClone();
    }

    /// <summary>A text that was there before has the comments it had then.</summary>
    public static void Return(JsonObject answers, string text)
    {
        if (answers[Texts]?[ConfigText.Digest(text)] is { } then) answers[Notes] = then.DeepClone();
    }

    /// <summary>What the operations of a patch on the file do to the comments.</summary>
    public static void Follow(JsonObject answers, JsonNode config, JsonNode ops)
    {
        if (answers[Notes] is null) return;
        var now = config.DeepClone();
        var notes = Rules(now).Select(r => Of(answers, r!)).ToList();
        var carried = new Dictionary<string, Note>();
        // The rule that had one under it in its block taken out by the operation before.
        int? shared = null;
        // Whether the rule at `i` begins a block.
        bool Begins(int i) => i <= 0 || i >= notes.Count || notes[i].Parted || notes[i].Above is not null || notes[i - 1].Below is not null;
        foreach (var op in ops.AsArray())
        {
            int? At(string name) => op![name]?.GetValue<int>();
            string? comment = op!["comment"]?.GetValue<string>(), some = comment is { Length: > 0 } ? comment : null;
            int? paired = shared;
            shared = null;
            switch (op["op"]!.GetValue<string>())
            {
                case "replace_rule" when At("rule") is { } i:
                    string was = Content(Rules(now)[i]!), becomes = Content(op["value"]!);
                    if (was != becomes) answers[Counts]![becomes] = answers[Counts]![was]?.DeepClone();
                    if (comment is null) break;
                    // Where it is written already, or on the rule's own line.
                    bool alone = Begins(i) && Begins(i + 1) && notes[i].Beside is null;
                    notes[i] = alone && notes[i].Above is not null ? notes[i] with { Above = some } : alone && notes[i].Below is not null ? notes[i] with { Below = some } : notes[i] with { Beside = some };
                    break;
                case "remove_rule" when At("rule") is { } i:
                    var gone = notes[i];
                    if (!Begins(i)) shared = i - 1;
                    if (Begins(i) && !Begins(i + 1)) (notes[i + 1], gone) = (notes[i + 1] with { Above = gone.Above, Parted = gone.Parted }, gone with { Above = null });
                    else if (!Begins(i) && Begins(i + 1)) (notes[i - 1], gone) = (notes[i - 1] with { Below = gone.Below }, gone with { Below = null });
                    else if (Begins(i) && i + 1 < notes.Count && gone.Parted) notes[i + 1] = notes[i + 1] with { Parted = true };
                    notes.RemoveAt(i);
                    carried[Content(Rules(now)[i]!)] = gone with { Parted = false };
                    break;
                case "insert_rule":
                    var added = carried.GetValueOrDefault(Content(op["value"]!)) ?? new();
                    if (comment is not null) added = added with { Beside = some };
                    // What a rule that stood alone had over and under it stays there where a block ends, and else is beside it.
                    bool titled = (added.Above ?? added.Below) is not null;
                    if (titled && !(At("after") is { } end ? Begins(end + 1) : At("before") is not { } front || front != paired && Begins(front) && Begins(front + 1) && notes[front].Above is not null))
                        (added, titled) = (new(Beside: string.Join('\n', new[] { added.Above, added.Beside, added.Below }.OfType<string>())), false);
                    if (At("after") is { } above)
                    {
                        if (!titled && notes[above].Below is not null) (added, notes[above]) = (added with { Below = notes[above].Below }, notes[above] with { Below = null });
                        notes.Insert(above + 1, added);
                    }
                    else if (At("before") is { } below)
                    {
                        if (!titled && Begins(below) && (below == paired || !Begins(below + 1) || notes[below].Above is null))
                            (added, notes[below]) = (added with { Above = notes[below].Above, Parted = notes[below].Parted }, notes[below] with { Above = null, Parted = false });
                        notes.Insert(below, added);
                    }
                    else notes.Add(added);
                    break;
                case "set_rule_block" when At("first") is { } first:
                    int last = At("last") ?? Enumerable.Range(first, notes.Count - first).First(i => Begins(i + 1));
                    if (op["above"]?.GetValue<string>() is { } over)
                    {
                        if (!Begins(first)) notes[first] = notes[first] with { Parted = true };
                        if (!Begins(last + 1)) notes[last + 1] = notes[last + 1] with { Parted = true };
                        notes[first] = notes[first] with { Above = over.Length > 0 ? over : null };
                    }
                    if (op["below"]?.GetValue<string>() is { } under) notes[last] = notes[last] with { Below = under.Length > 0 ? under : null };
                    break;
            }
            SampleConfig.Patch(now, new JsonArray(op.DeepClone()));
        }
        foreach (var (rule, note) in Rules(now).Zip(notes)) answers[Notes]![Content(rule!)] = JsonSerializer.SerializeToNode(note);
    }

    /// <summary>The blocks, the comments and the counts of the rules in effect, as the kernel says them.</summary>
    public static void Lay(JsonObject answers)
    {
        if (answers[Notes] is null) return;
        var view = answers["config.get"]!;
        var rules = Rules(view["config"]!).Select(r => r!).ToList();
        var notes = rules.Select(r => Of(answers, r)).ToList();
        List<int> firsts = [.. Enumerable.Range(0, notes.Count).Where(i => i == 0 || notes[i].Parted || notes[i].Above is not null || notes[i - 1].Below is not null)];
        var blocks = firsts.Select((first, n) =>
        {
            int last = (n + 1 < firsts.Count ? firsts[n + 1] : notes.Count) - 1;
            return new RuleBlock { First = (ulong)first, Above = notes[first].Above, Below = notes[last].Below, Spaced = notes[first].Parted || first > 0 && notes[first - 1].Below is not null ? true : null };
        }).ToList();
        view["rule_blocks"] = blocks.Count > 1 || blocks.Exists(b => b.Above is not null || b.Below is not null) ? JsonSerializer.SerializeToNode(blocks, Wire.Options) : null;
        var comments = new List<RuleComment>();
        for (int i = 0; i < notes.Count; i++)
        {
            bool alone = firsts.Contains(i) && (i + 1 == notes.Count || firsts.Contains(i + 1));
            string text = string.Join('\n', (alone ? new[] { notes[i].Above, notes[i].Beside, notes[i].Below } : [notes[i].Beside]).OfType<string>());
            if (text.Length > 0) comments.Add(new() { Index = (ulong)i, Text = text, Beside = notes[i].Beside });
        }
        view["rule_comments"] = comments.Count > 0 ? JsonSerializer.SerializeToNode(comments, Wire.Options) : null;
        if (answers["route.hits"] is not { } hits) return;
        hits["rules"] = new JsonArray([.. rules.Select((r, i) =>
        {
            var count = answers[Counts]![Content(r)].Deserialize<HitCount>(Wire.Options);
            return JsonSerializer.SerializeToNode(new RuleHit { Index = (ulong)i, Name = r["name"]?.GetValue<string>(), Hits = count?.Hits ?? 0, LastHitMs = count?.LastHitMs, SinceMs = count?.SinceMs }, Wire.Options);
        })]);
        if (answers["config.plan"] is { } plan) plan["findings"] = new JsonArray();
    }

    /// <summary>Has recorded connections go by these rules.</summary>
    public static JsonNode Route(JsonObject answers, JsonNode page, ulong generation)
    {
        if (answers[Notes] is null) return page;
        var config = answers["config.get"]!["config"]!;
        foreach (var flow in page["flows"]!.AsArray())
        {
            var (host, _) = FlowRow.Split(flow!["destination"]!.GetValue<string>());
            int? at = SampleRoute.Match(config, flow["domain"]?.GetValue<string>() ?? host, answers["state.get"]!["mode"]!.GetValue<string>(), flow["network"]!.GetValue<string>());
            flow["route"]!["reason"] = at is { } i ? $"rule {i + 1}{(Rules(config)[i]!["name"] is { } name ? $" ({name})" : "")}" : "final";
            flow["generation"] = generation;
        }
        return page;
    }
}
