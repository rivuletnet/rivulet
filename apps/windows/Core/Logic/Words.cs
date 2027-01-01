using System.Globalization;
using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// The text table's phrases (`apps/text.toml`) by key: every word of a concept the kernel
/// names is read from there. A key the table does not have shows itself.
/// </summary>
public static class Words
{
    private static readonly Dictionary<string, string> None = [];

    public static string Text(IReadOnlyDictionary<string, string> family, string key, IReadOnlyDictionary<string, string>? args = null) =>
        family.TryGetValue(key, out string? phrase) ? TextTable.Fill(phrase, args ?? None) : key;

    public static string Word(string key) => Text(TextTable.Word, key);
    /// <summary>What is somebody's: `airport 的规则`, but `小舟云的规则`.</summary>
    public static string Whose(string name, string what) => L.Language != "zh" ? L.F("Whose", name, what) : name + " 的"[TextTable.After(name, " 的", 0)..] + what;
    public static string Word(string prefix, string value) => TextTable.Word.GetValueOrDefault($"{prefix}.{value}", value);
    /// <summary>What an inference says is wrong, by the kernel's word for it.</summary>
    public static string State(string raw) => Word("insight_state", raw);
    public static string Reason(string key) => Text(TextTable.Reason, key);
    public static string Stage(InsightStage stage) => Text(TextTable.Stage, stage.Name());
    public static string Kind(ConclusionObjectKind kind) => Text(TextTable.ObjectKind, kind.Name());
    public static string Level(ConclusionLevel level) => Text(TextTable.Level, level.Name());
    public static string Button(ConclusionButton button) => Text(TextTable.Button, button.Name());

    public static string Direct => Word("mode.direct");
    public static readonly string Blocked = L.Get("Block");
    public static string Global => Word("mode.global");
    public static string PickGroup => Word("group_name.pick");
    public static string AutoGroup => Word("group_name.auto");
    public static string Rule => Word("mode.rule");
    public static string Download => Word("side.download");
    public static string Upload => Word("side.upload");
    public static string SystemProxy => Word("capture_way.system_proxy");
    public static string Tun => Word("capture_way.tun");
    public static string Node => Kind(ConclusionObjectKind.Node);
    public static string RuleSet => Kind(ConclusionObjectKind.RuleSet);
    public static string Subscription => Kind(ConclusionObjectKind.Subscription);
    public static string Test => Word("group_switch_reason.probe");

    public static readonly string Updating = L.Get("Updating");

    public static string Traffic => Text(TextTable.Event, "traffic");

    public static string Line(int number) => Text(TextTable.Word, "line", new Dictionary<string, string> { ["line"] = $"{number}" });
    /// <summary>Until when something holds: `52 分钟后到期`.</summary>
    public static string Expires(string when) => Text(TextTable.Attention, "subscription_expiring", new Dictionary<string, string> { ["expire_day"] = when });

    public static string Mode(string mode) => Word("mode", mode);

    /// <summary>Why a source's node was left out.</summary>
    public static string Skipped(SkipReason why) => why switch
    {
        SkipReason.UnsupportedType => Reason("subscription.unsupported_type"),
        SkipReason.UnsupportedField => Reason("subscription.unsupported_option"),
        SkipReason.InvalidField => Reason("subscription.invalid_field"),
        _ => why.Name(),
    };

    /// <summary>Joins the parts that are there with ` · `.</summary>
    public static string Join(params IEnumerable<string?> parts) => string.Join(" · ", parts.Where(p => !string.IsNullOrEmpty(p)));

    /// <summary>A site's name; one from the old catalog says so.</summary>
    public static string Site(string name) => IsDomain(name) ? name : HistoricalSite(name);

    public static string HistoricalSite(string id)
    {
        string? prefix = new[] { "service:", "atlas:", "legacy:" }.FirstOrDefault(p => id.StartsWith(p, StringComparison.Ordinal));
        return id[(prefix?.Length ?? 0)..] + L.Get("LegacyCategory");
    }

    public static bool IsDomain(string name)
    {
        string[] labels = name.Split('.');
        return name.Length <= 253 && labels.Length > 1 && labels[^1].Any(char.IsAsciiLetterLower)
            && labels.All(l => l.Length is >= 1 and <= 63 && l[0] != '-' && l[^1] != '-' && l.All(c => char.IsAsciiLetterLower(c) || char.IsAsciiDigit(c) || c == '-'));
    }
}

/// <summary>
/// The words for the kernel's reason codes: the table's phrase with the code's params filled
/// in, or the kernel's English message for a code this version does not know.
/// </summary>
public static class ReasonText
{
    public static string Of(ReasonCode? code, IReadOnlyDictionary<string, JsonElement>? args, string message) =>
        code is { } c && Phrase(c.Name(), args) is { } phrase ? phrase : message;

    public static string Of(Reason reason) => Of(reason.Code, reason.Params, reason.Code.Name());

    /// <summary>A failed call in words.</summary>
    public static string Of(Exception error)
    {
        if (error is not RpcException { Reason: { } reason } rpc) return error.Message;
        if (ConfigIssue.AboutComment(error) is { } said) return said;
        string text = Of(reason, rpc.Params, rpc.Message);
        // What to put right, only the kernel's own words say.
        string more = ConfigIssue.Of(rpc) is { Count: > 0 } problems ? string.Join("\n", problems.Take(3).Select(p => p.Text)) : rpc.Message;
        return text != more && more.Length > 0 && reason is ReasonCode.RpcInvalidConfig or ReasonCode.RpcInvalidParams or ReasonCode.RpcInternal or ReasonCode.RpcInvalidRequest
            or ReasonCode.ConfigInvalidValue or ReasonCode.OverlayInvalid ? L.F("WithDetail", text, more) : text;
    }

    /// <summary>The table's phrase; null for a code it does not have, or one that is all params and has none.</summary>
    public static string? Phrase(string code, IReadOnlyDictionary<string, JsonElement>? args)
    {
        var p = new Params(args);
        return Filled(TextTable.Reason, code, [Variant(code, p)], p);
    }

    /// <summary>A phrase without the status in brackets and without what to do about it, which it says after a dot.</summary>
    public static string Briefly(string phrase)
    {
        foreach (string end in new[] { L.Get("OpenParenthesis"), " · " }) if (phrase.IndexOf(end, StringComparison.Ordinal) is > 0 and var at) phrase = phrase[..at];
        return phrase;
    }

    /// <summary>Whether the address is what to look at after a failed download.</summary>
    public static bool BlamesAddress(ReasonCode? code) =>
        code is ReasonCode.DownloadAddress or ReasonCode.DownloadDns or ReasonCode.DownloadCertificate or ReasonCode.DownloadRefused or ReasonCode.DownloadNotFound;

    /// <summary>What to do about a reason; null when the table has nothing to say.</summary>
    public static string? Next(ReasonCode? code, IReadOnlyDictionary<string, JsonElement>? args)
    {
        var p = new Params(args);
        return code is { } c ? Filled(TextTable.Next, c.Name(), [p.String("platform") is "ios" or "android" ? "phone" : null, p.String("role")], p) : null;
    }

    public static string? Next(Exception error) => error is RpcException rpc ? Next(rpc.Reason, rpc.Params) : null;

    /// <summary>What went wrong, and what to do about it on the next line.</summary>
    public static string Whole(Exception error) => Next(error) is { } next ? $"{Of(error)}\n{next}" : Of(error);

    private static string? Filled(IReadOnlyDictionary<string, string> family, string code, IEnumerable<string?> variants, Params p)
    {
        string? phrase = variants.OfType<string>().Select(v => family.GetValueOrDefault($"{code}/{v}")).FirstOrDefault(f => f is not null) ?? family.GetValueOrDefault(code);
        if (phrase is null) return null;
        string text = TextTable.Fill(phrase, Args(code, p));
        return text.Length == 0 ? null : text;
    }

    /// <summary>The second wording a code's params pick (`key/variant` in the table).</summary>
    private static string? Variant(string code, Params p) => code switch
    {
        "config.tun_address" => p.Is("route_table_visible", false) ? "no_route_table" : null,
        "route.mtu_clamped" => p.Int("observation") is null ? null : "observation",
        "dns.system_resolver_unavailable" => p.String("cause"),
        "dns.rejected" => p.String("method"),
        "download.status" or "latency.status" => p.Int("status") is null ? "unknown" : null,
        // A computer has no VPN to turn off: its kernel stops.
        "link.device_stopped" or "link.device_lost" => p.String("platform") is null or "ios" or "android" ? null : "computer",
        "flow.relay_failed" => p.String("io_kind") is null ? "unknown" : null,
        _ => null,
    };

    private static Dictionary<string, string> Args(string code, Params p)
    {
        var o = new Dictionary<string, string>();
        void Put(string name, string? value)
        {
            if (!string.IsNullOrEmpty(value)) o[name] = value;
        }
        foreach (string name in p.Names) Put(name, p.String(name) ?? p.List(name));
        foreach (string way in new[] { "outbound", "member" }) if (p.String(way) is { } name) Put(way, Nodes.Label(name));
        if (p.String("group") is { } group) Put("group", Nodes.GroupLabel(group));
        if (p.Int("timeout_ms") is { } timeout)
            Put("timeout", timeout < 1000 ? $"{timeout} {L.Get("Millisecond")}" : (timeout / 1000.0).ToString("0.#", L.Current) + " " + L.Get("Second"));
        if (p.Int("elapsed_ms") is { } elapsed) Put("elapsed", $"{elapsed} {L.Get("Millisecond")}");
        if (p.Int("last_seen_ms") is { } seen) Put("seen", $"{Format.Day((ulong)seen)} {Format.HourMinute((ulong)seen)}");
        if (p.Int("last_seen_ms") is { } last) Put("ago", Format.Ago((ulong)last, Clock.Now));
        if (p.Int("limit_bytes") is { } limit) Put("size_limit", Format.Bytes(limit));
        if (p.Int("rule") is { } rule) Put("rule_number", $"{rule + 1}");
        Put("rule", p.Int("rule") is { } i ? $"#{i + 1}" + (p.String("rule_name") is { } n ? " " + n : "") : p.String("rule_name") ?? L.Get("Default"));
        if (p.Int("running_handover_version") is { } from && p.Int("new_handover_version") is { } to) Put("versions", $"{from} → {to}");
        if (p.Int("line") is { } line) Put("at", p.Int("column") is { } column ? $"{line}:{column}" : $"{line}");
        foreach (string word in new[] { "peer", "side", "io_kind", "link_path" })
            if (p.String(word) is { } v) Put(word, Words.Word(word, v));
        if (p.String("here") is { } here) Put("here_word", ShellWord(here));
        if (p.String("action") is { } action) Put("action", Words.Word("family_action", action));
        if (p.String("stage") is { } stage) Put("stage", Words.Word(code.StartsWith("diagnose.", StringComparison.Ordinal) ? "probe_stage" : "latency_stage", stage));
        if (code == "route.unsupported") Put("network", p.String("network")?.ToUpperInvariant());
        if (p.Get("scopes") is { ValueKind: JsonValueKind.Object } scopes)
            Put("scopes", string.Join(L.Get("Comma"), scopes.EnumerateObject().OrderBy(s => s.Name, StringComparer.Ordinal)
                .Select(s => $"{(s.Name == "." ? L.Get("DefaultDomain") : s.Name)} → {Params.Join(s.Value)}")));
        return o;
    }

    /// <summary>A name as one word of a command.</summary>
    private static string ShellWord(string text) => !text.StartsWith('-') && text.All(c => char.IsLetterOrDigit(c) || c is '/' or '.' or '_' or '-') ? text : $"'{text.Replace("'", "'\\''", StringComparison.Ordinal)}'";

    /// <summary>A code's params read leniently: a missing or mistyped one is null and its part left out.</summary>
    private readonly struct Params(IReadOnlyDictionary<string, JsonElement>? values)
    {
        public IEnumerable<string> Names => values?.Keys ?? [];
        public JsonElement? Get(string key) => values is not null && values.TryGetValue(key, out var v) ? v : null;
        public string? String(string key) => Get(key) switch
        {
            { ValueKind: JsonValueKind.String } v => v.GetString() is { Length: > 0 } s ? s : null,
            { ValueKind: JsonValueKind.Number } v => v.GetRawText(),
            _ => null,
        };
        public long? Int(string key) => Get(key) is { ValueKind: JsonValueKind.Number } v ? (long)v.GetDouble() : null;
        public bool Is(string key, bool value) => Get(key)?.ValueKind == (value ? JsonValueKind.True : JsonValueKind.False);
        public string? List(string key) => Get(key) is { ValueKind: JsonValueKind.Array } v ? Join(v) : null;
        public static string Join(JsonElement list) => list.ValueKind != JsonValueKind.Array ? "" :
            string.Join(L.Get("ListSeparator"), list.EnumerateArray().Where(x => x.ValueKind == JsonValueKind.String).Select(x => x.GetString()));
    }
}

/// <summary>
/// A conclusion's words: its headline by kind, the line under it, and what the kernel does
/// about it. The kernel names the values; this fills in the ones the table's header asks the
/// client to work out.
/// </summary>
public static class ConclusionText
{
    internal static string? Phrase(IReadOnlyDictionary<string, string> family, string kind, string text)
    {
        // The kernel may name a variant of the kind's phrase (`conclusion.node_slow/failing_more`).
        string key = text.StartsWith("conclusion.", StringComparison.Ordinal) ? text["conclusion.".Length..] : kind;
        return family.GetValueOrDefault(key) ?? family.GetValueOrDefault(kind);
    }

    public static string Headline(string kind, string text, IReadOnlyDictionary<string, string>? args, Func<string, string?>? network = null) =>
        Phrase(TextTable.Conclusion, kind, text) is { } p && TextTable.Fill(p, Args(args, network)) is { Length: > 0 } s ? s : kind;

    public static string Headline(Conclusion c, Func<string, string?>? network = null) => Headline(c.Kind.Name(), c.Text, c.Args, network);

    /// <summary>The figures under the headline; null for a kind without them.</summary>
    public static string? Detail(string kind, string text, IReadOnlyDictionary<string, string>? args, Func<string, string?>? network = null) =>
        Phrase(TextTable.Attention, kind, text) is { } p && TextTable.Fill(p, Args(args, network)) is { Length: > 0 } s ? s : null;

    public static string? Detail(Conclusion c, Func<string, string?>? network = null) => Detail(c.Kind.Name(), c.Text, c.Args, network);

    /// <summary>A conclusion the kernel handles, in one line: `IPv6 不通，改走 IPv4`.</summary>
    public static string Handled(string headline, ConclusionAction? action) =>
        action is { } a ? headline + L.Get("Comma") + Words.Text(TextTable.Action, a.Name()) : headline;

    /// <summary>The phrase for the cause of an inference when its name alone says too much: `{outbound} 或本地网络`.</summary>
    internal static string? Cause(InsightFinding f) =>
        f.Cause?.Text is { } text && text.StartsWith("word.", StringComparison.Ordinal) ? TextTable.Word.GetValueOrDefault(text["word.".Length..]) : null;

    /// <summary>An attention item's kind, the sentence the kernel names, and the scalar fields of its `data` as text, the way the kernel makes a conclusion's args of them.</summary>
    public static (string Kind, string Text, Dictionary<string, string> Args) Flatten(JsonElement item)
    {
        var args = new Dictionary<string, string>();
        string kind = item.TryGetProperty("kind", out var k) ? k.GetString() ?? "" : "", text = item.TryGetProperty("text", out var t) ? t.GetString() ?? "" : "";
        if (item.TryGetProperty("data", out var data) && data.ValueKind == JsonValueKind.Object)
            foreach (var p in data.EnumerateObject())
                if (Scalar(p.Value) is { } value) args[p.Name] = value;
        return (kind, text, args);

        static string? Scalar(JsonElement v) => v.ValueKind switch
        {
            JsonValueKind.String => v.GetString(),
            JsonValueKind.Number or JsonValueKind.True or JsonValueKind.False => v.GetRawText(),
            JsonValueKind.Array => string.Join(", ", v.EnumerateArray().Select(Scalar).Where(s => s is not null)),
            _ => null,
        };
    }

    internal static Dictionary<string, string> Args(IReadOnlyDictionary<string, string>? args, Func<string, string?>? network = null)
    {
        var o = new Dictionary<string, string>(args ?? new Dictionary<string, string>());
        string? Get(string name) => args?.GetValueOrDefault(name);
        ulong? Number(string name) => double.TryParse(Get(name), CultureInfo.InvariantCulture, out double d) && d >= 0 ? (ulong)d : null;
        string[] List(string name) => (Get(name) ?? "").Split(',', StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries);
        if (Get("network") is { } id) o["network"] = network?.Invoke(id) ?? id;
        if (Get("outbound") is { } outbound) o["outbound"] = Nodes.Label(outbound);
        if (Get("group") is { } group) o["group"] = Nodes.GroupLabel(group);
        if (Get("service") is { } service) o["service"] = Get("site_name") ?? Words.Site(service);
        if (Get("stage") is { } stage) o["stage"] = Words.Text(TextTable.Stage, stage);
        if (Number("window_ms") is { } window) o["window"] = Format.Duration(window);
        foreach ((string rate, string percent) in new[] { ("failure_rate", "failure_percent"), ("loss_rate", "loss_percent") })
            if (double.TryParse(Get(rate), CultureInfo.InvariantCulture, out double value)) o[percent] = $"{Math.Round(value * 100)}";
        if (Get("outbounds") is not null) o["outbound_count"] = $"{List("outbounds").Length}";
        if (Get("states") is not null) o["states"] = string.Join(L.Get("ListSeparator"), List("states").Select(Words.State));
        if (Get("stores") is not null) o["stores"] = string.Join(L.Get("ListSeparator"), List("stores").Select(s => Words.Word("state_store", s)));
        if (Get("which") is { } which) o["which"] = Words.Word("capture_way", which);
        if (Number("expire_ms") is { } expire) o["expire_day"] = Format.Day(expire);
        if (Number("used_bytes") is { } used && Number("total_bytes") is { } total)
        {
            o["left"] = Format.Plan(total > used ? total - used : 0);
            o["used"] = $"{Format.Plan(used)} / {Format.Plan(total)}";
        }
        if (!o.ContainsKey("details"))
        {
            string? details = Get("code") is { } code ? ReasonText.Phrase(code, null) : null;
            details ??= Get("category") is { } category ? Failure(category) : null;
            if (details is not null) o["details"] = details;
        }
        return o;
    }

    /// <summary>Why a download failed, by its category when the kernel gave no code.</summary>
    public static string? Failure(string category) => ReasonText.Phrase(category switch
    {
        "invalid_content" => "rule_set.invalid_content",
        "read" => "resource.read",
        "cache" => "download.no_cached_content",
        _ => "download." + category,
    }, null);
}

/// <summary>Networks by the names people see.</summary>
public static class NetworkNames
{
    /// <summary>A name from the kernel takes precedence over the local connection's name.</summary>
    public static string Label(NetworkIdentity n, string? local = null) =>
        n.NameSource is NetworkNameSource.User or NetworkNameSource.Wifi && !string.IsNullOrWhiteSpace(n.Name) ? n.Name : Fallback(n, local);

    private static string Derived(NetworkIdentity n) => n.Kind switch
    {
        NetworkKind.Wifi => Words.Join("Wi-Fi", n.Gateway),
        NetworkKind.Wired => Words.Join(L.Get("Wired"), n.Gateway),
        NetworkKind.Cellular => L.Get("Cellular"),
        _ => string.IsNullOrWhiteSpace(n.Name) ? L.Get("UnknownNetwork") : n.Name,
    };

    /// <summary>The kinds of network a rule can name, as the configuration writes them.</summary>
    public static readonly IReadOnlyList<string> Types = ["wifi", "wired", "cellular", "other"];

    /// <summary>A kind by its name: `Wi-Fi`, `有线`.</summary>
    public static string Type(string key) => key switch { "wifi" => "Wi-Fi", "wired" => L.Get("Wired"), "cellular" => L.Get("Cellular"), "other" => L.Get("Other"), _ => key };

    /// <summary>The name the user gave, to edit.</summary>
    public static string? Given(NetworkIdentity n) => n.NameSource == NetworkNameSource.User ? n.Name : null;

    /// <summary>What the network is called without the user's name.</summary>
    public static string Fallback(NetworkIdentity n, string? local = null) =>
        !string.IsNullOrWhiteSpace(n.WifiName) ? n.WifiName : !string.IsNullOrWhiteSpace(local) ? local : Derived(n);
}
