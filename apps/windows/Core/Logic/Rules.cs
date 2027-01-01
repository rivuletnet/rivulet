using System.Net;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;
using Rivulet.Control;

namespace Rivulet;

/// <summary>A route rule's conditions and target in words, and the values the editor makes of them.</summary>
public static partial class RuleText
{
    public enum Kind { Text, Bool, Port, Network, NetworkType, Reference }

    public sealed record Field(string Key, string Label, Kind Kind = Kind.Text);

    /// <summary>The conditions, in the order the editor lists them.</summary>
    public static readonly IReadOnlyList<Field> Fields =
    [
        new("domain_suffix", "域名后缀"), new("domain", "域名"), new("domain_keyword", "域名关键字"), new("domain_wildcard", "域名通配"), new("domain_regex", "域名正则"),
        new("rule_set", Words.RuleSet, Kind.Reference), new("ip_cidr", "IP 段"), new("ip_is_private", "私有地址", Kind.Bool), new("port", L.Get("Port"), Kind.Port),
        new("port_range", "端口范围"), new("network", "协议", Kind.Network), new("ip_protocol", "IP 协议"), new("process_name", "进程名"), new("process_path", "进程路径"),
        new("package_name", "应用标识"), new("protocol", "应用协议"), new("inbound", "入站", Kind.Reference), new("mode", "模式", Kind.Reference), new("preferred_by", "属于", Kind.Reference),
        new("source_ip_cidr", "来源 IP 段"), new("source_ip_is_private", "来源是私有地址", Kind.Bool), new("source_port", "来源端口", Kind.Port),
        new("source_port_range", "来源端口范围"), new("auth_user", "认证用户"), new("network_type", "网络类型", Kind.NetworkType), new("wifi_ssid", "Wi-Fi 名"),
    ];

    private static readonly Dictionary<string, int> Order = Fields.Select((f, i) => (f.Key, i)).ToDictionary(x => x.Key, x => x.i);
    private static readonly HashSet<string> Others = ["name", "disabled", "resolve", "action", "to", "method"];

    /// <summary>Whether a field's values can hold commas and spaces, and so stand one on a line.</summary>
    public static bool ByLine(string key) => key is "process_name" or "process_path" or "wifi_ssid";

    /// <summary>What the kernel can tell a connection to be, the likeliest wanted first.</summary>
    public static readonly IReadOnlyList<string> Protocols = ["quic", "bittorrent", "http", "tls", "dns", "stun"];
    public static readonly IReadOnlyList<string> Networks = ["udp", "tcp", "icmp"];

    /// <summary>Whether a key says what becomes of a rule's connections, and not which they are.</summary>
    public static bool IsOther(string key) => Others.Contains(key);

    /// <summary>A value of a field as people read it: a mode, a protocol or a kind of network by its name.</summary>
    public static string Shown(string field, string value) => field switch
    {
        "mode" => Words.Mode(value),
        "network" => value is "tcp" or "udp" or "icmp" ? value.ToUpperInvariant() : value,
        "protocol" => Protocols.Contains(value) ? Words.Word("protocol." + value) : value,
        "network_type" => NetworkNames.Type(value),
        _ => value,
    };

    /// <summary>What a value of a field looks like.</summary>
    public static string Example(string key) => key switch
    {
        "domain_suffix" => "example.com", "domain" => "www.example.com", "domain_keyword" => "example", "domain_wildcard" => "*.example.com", "domain_regex" => @"^api\.",
        "ip_cidr" => "10.0.0.0/8", "source_ip_cidr" => "192.168.1.0/24", "port" or "source_port" => "443", "port_range" or "source_port_range" => "8000:9000",
        "network" => "tcp, udp", "process_name" => "curl.exe", "process_path" => @"C:\Program Files\App\app.exe", "protocol" => "tls", "auth_user" => "alice", "wifi_ssid" => "Home", _ => "",
    };

    public static Field? Find(string key) => Order.TryGetValue(key, out int i) ? Fields[i] : null;

    /// <summary>What a rule in the history is about: its name, else what its telling condition holds.</summary>
    public static string Brief(HistoryRule r)
    {
        if (r.Name is { Length: > 0 } name) return name.StartsWith(Rerouting.Prefix, StringComparison.Ordinal) ? name[Rerouting.Prefix.Length..] : name;
        if (r.Field is not { } field || r.Values is not { Count: > 0 } values) return Words.Text(TextTable.Message, "history_rule_some");
        // A domain, an app or a rule set says itself what it is.
        bool plain = field.StartsWith("domain", StringComparison.Ordinal) || field is "rule_set" or "ip_cidr" or "process_name" or "process_path" or "package_name";
        return $"{(plain ? "" : $"{Find(field)?.Label ?? field} ")}{string.Join(L.Get("ListSeparator"), values)}{(r.Count > (ulong)values.Count ? $" 等 {r.Count} 个" : "")}";
    }

    public sealed record Condition(bool Negate, string Field, IReadOnlyList<string> Values);

    public static string Plain(JsonElement v) => v.ValueKind == JsonValueKind.String ? v.GetString()! : v.GetRawText();
    private static List<string> Values(JsonElement v) => v.ValueKind == JsonValueKind.Array ? [.. v.EnumerateArray().Select(Plain)] : [Plain(v)];

    private static JsonProperty? Single(JsonElement v) =>
        v.ValueKind == JsonValueKind.Object && v.EnumerateObject().ToList() is [var one] && one.Name is not ("any" or "all" or "not") ? one : null;

    /// <summary>The conditions one by one, and the keys of those that do not come apart like that.</summary>
    public static (List<Condition> Conditions, List<string> Extra) Conditions(JsonElement rule)
    {
        var found = new List<Condition>();
        var extra = new List<string>();
        if (rule.ValueKind != JsonValueKind.Object) return (found, extra);
        foreach (var p in rule.EnumerateObject().Where(p => !Others.Contains(p.Name)).OrderBy(p => Order.GetValueOrDefault(p.Name, 99)).ThenBy(p => p.Name, StringComparer.Ordinal))
        {
            if (p.Name == "not")
            {
                var any = DeviceShape.List(p.Value, "any").Select(Single).ToList();
                if (Single(p.Value) is { } one) found.Add(new(true, one.Name, Values(one.Value)));
                else if (any.Count > 0 && any.All(a => a is not null) && p.Value.EnumerateObject().Count() == 1) found.AddRange(any.Select(a => new Condition(true, a!.Value.Name, Values(a.Value.Value))));
                else extra.Add(p.Name);
            }
            else if (Order.ContainsKey(p.Name)) found.Add(new(false, p.Name, Values(p.Value)));
            else extra.Add(p.Name);
        }
        return (found, extra);
    }

    /// <summary>Fields whose values say themselves what they are.</summary>
    private static bool Plainly(string field) => field is "network" or "protocol";

    /// <summary>The conditions of a rule that asks for any one of them and for nothing else; null for any other.</summary>
    public static List<Condition>? Alternatives(JsonElement rule) => Listed(rule, "any");

    /// <summary>The same of one that lists what must hold together, each about something else.</summary>
    public static List<Condition>? Together(JsonElement rule) =>
        Listed(rule, "all") is { } all && all.Where(c => !c.Negate).GroupBy(c => c.Field).All(g => g.Count() == 1) ? all : null;

    private static List<Condition>? Listed(JsonElement rule, string key)
    {
        if (DeviceShape.Get(rule, key) is not { ValueKind: JsonValueKind.Array } list || list.GetArrayLength() == 0 || rule.EnumerateObject().Any(p => p.Name != key && !Others.Contains(p.Name))) return null;
        var found = new List<Condition>();
        foreach (var part in list.EnumerateArray())
        {
            bool negate = part.ValueKind == JsonValueKind.Object && part.EnumerateObject().Count() == 1 && DeviceShape.Get(part, "not") is not null;
            if (Single(negate ? DeviceShape.Get(part, "not")!.Value : part) is not { } one || !Order.ContainsKey(one.Name)) return null;
            found.Add(new(negate, one.Name, Values(one.Value)));
        }
        return found;
    }

    private static string Token(Condition c, int most)
    {
        var field = Find(c.Field);
        string label = field?.Label ?? c.Field, not = c.Negate ? "≠ " : "";
        if (field?.Kind == Kind.Bool) return (c.Values.FirstOrDefault() != "false") != c.Negate ? label : "非" + label;
        var shown = c.Values.Select(v => Shown(c.Field, v)).ToList();
        if (Plainly(c.Field)) return not + string.Join(L.Get("ListSeparator"), shown);
        return $"{label} {not}{(shown.Count <= most ? string.Join(L.Get("ListSeparator"), shown) : $"{string.Join(L.Get("ListSeparator"), shown.Take(most))} 等 {shown.Count} 个")}";
    }

    /// <summary>`域名后缀 example.com · UDP · 端口 ≠ 53`, or `… 或 …` where any one is enough.</summary>
    /// <param name="most">How many values of a condition it names.</param>
    public static string Summary(JsonElement rule, int most = 2)
    {
        if (Alternatives(rule) is { } either) return string.Join(" 或 ", either.Select(c => Token(c, most)));
        var (conditions, extra) = Conditions(rule);
        var parts = conditions.Select(c => Token(c, most)).Concat(extra.Select(e => Combined(e, DeviceShape.Get(rule, e)))).ToList();
        return parts.Count > 0 ? string.Join(" · ", parts) : "所有连接";
    }

    /// <summary>A combined condition in a few words, its first two parts: `任一：私有地址、IP 段 10.0.0.0/8`, `不满足：…`.</summary>
    public static string Combined(string key, JsonElement? value)
    {
        List<string> parts = value switch { { ValueKind: JsonValueKind.Array } list => [.. list.EnumerateArray().Select(v => Summary(v))], { } one => [Summary(one)], _ => [] };
        string shown = parts.Count <= 2 ? string.Join(L.Get("ListSeparator"), parts) : $"{string.Join(L.Get("ListSeparator"), parts.Take(2))} 等 {parts.Count} 项";
        return key switch { "any" => "任一：" + shown, "all" => "同时：" + shown, "not" => "不满足：" + shown, _ => shown.Length > 0 ? L.F("WithDetail", key, shown) : key };
    }

    /// <summary>What to call a rule in one line: its name, or else its conditions.</summary>
    public static string Title(JsonElement rule) => Name(rule) ?? Summary(rule);

    /// <summary>The rule sets a rule asks for.</summary>
    public static IEnumerable<string> Sets(JsonElement rule) => Conditions(rule).Conditions.Concat(Alternatives(rule) ?? []).Where(c => c.Field == "rule_set" && !c.Negate).SelectMany(c => c.Values);

    /// <summary>The grey line under a rule: what it asks for when its name is over it, else what is written beside it, else what its rule sets are.</summary>
    /// <param name="comment">What is written beside it, in one line.</param>
    public static string? Second(JsonElement rule, string? comment, IReadOnlyList<RuleSetStatus> sets)
    {
        if (Name(rule) is not null) return Summary(rule);
        if (comment is not null) return comment;
        var named = Sets(rule).ToHashSet();
        return RuleSetText.Kind([.. sets.Where(s => named.Contains(s.Name))]);
    }

    /// <summary>Whether it takes every connection that comes to it.</summary>
    public static bool TakesAll(JsonElement rule) => Conditions(rule) is { Conditions.Count: 0, Extra.Count: 0 };

    public static string? Name(JsonElement rule) => DeviceShape.Text(rule, "name") is { Length: > 0 } name ? name : null;
    public static bool Disabled(JsonElement rule) => DeviceShape.Get(rule, "disabled") is { ValueKind: JsonValueKind.True };
    public static bool Rejects(JsonElement rule) => DeviceShape.Text(rule, "action") == "reject";
    public static bool Drops(JsonElement rule) => DeviceShape.Text(rule, "method") == "drop";

    // An address of a page: what stands before its host, and after it.
    [GeneratedRegex(@"(?<![^\s,，、])(?:(?<scheme>[A-Za-z][A-Za-z0-9+.-]*)://)?(?:[^\s,，、/?#@]*@)?(?<host>\[[^\]\s]*\]|[^\s,，、/?#@:\[]+)(?<port>:\d*)?(?<path>[/?#](?(scheme)(?:[^\s,，、]|,(?!\s|$|[A-Za-z][A-Za-z0-9+.-]*://))*|[^\s,，、]*))?")]
    private static partial Regex PageAddress { get; }

    /// <summary>Takes the domains out of the addresses of pages that were put where a domain belongs. Without `www.` a suffix is of the whole site.</summary>
    public static string Domains(string field, string text) => field is not ("domain" or "domain_suffix" or "domain_keyword") ? text : PageAddress.Replace(text, m =>
    {
        // Only a scheme so far, or no address at all.
        if (!m.Groups["scheme"].Success && (!m.Groups["path"].Success || m.Groups["path"].Value.StartsWith("//", StringComparison.Ordinal))) return m.Value;
        string host = m.Groups["host"].Value.Trim('[', ']').ToLowerInvariant();
        return field != "domain" && host.StartsWith("www.", StringComparison.Ordinal) && host.Count(c => c == '.') > 1 ? host[4..] : host;
    });

    [GeneratedRegex(@"^[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$")]
    private static partial Regex HostName { get; }

    /// <summary>
    /// What was typed as a destination to ask about: `example.com` is `example.com:443`; null
    /// for text that is no host and only filters the list.
    /// </summary>
    public static string? Destination(string text)
    {
        string t = text.Trim();
        if (t.Length == 0 || t.Contains(' ')) return null;
        bool http = t.StartsWith("http://", StringComparison.OrdinalIgnoreCase);
        if (t.IndexOf("://", StringComparison.Ordinal) is >= 0 and var scheme) t = t[(scheme + 3)..];
        if (t.IndexOf('/') is >= 0 and var path) t = t[..path];
        var (host, port) = FlowRow.Split(t);
        bool address = IPAddress.TryParse(host, out var ip) && (host.Contains(':') || host.Count(c => c == '.') == 3);
        // A name needs a letter somewhere to be more than a version number.
        if (!address && !(HostName.IsMatch(host) && host.Any(char.IsAsciiLetter))) return null;
        if (port.Length == 0) port = http ? "80" : "443";
        return ip?.AddressFamily == System.Net.Sockets.AddressFamily.InterNetworkV6 ? $"[{host}]:{port}" : $"{host}:{port}";
    }
}

/// <summary>A rule in effect and where it comes from.</summary>
/// <param name="Index">Its place among the rules in effect.</param>
/// <param name="FileIndex">Its place in the file, when the file has it.</param>
/// <param name="Overlay">The temporary change that put it there.</param>
public sealed record RuleOrigin(int Index, JsonElement Rule, int? FileIndex, Overlay? Overlay)
{
    public static List<RuleOrigin> List(ConfigView config)
    {
        var file = DeviceShape.List(config.File.Config, "rules").ToList();
        var added = config.Overlays.Select(o => (Overlay: o, Rules: (o.Ops.ValueKind == JsonValueKind.Array ? o.Ops.EnumerateArray() : default)
            .Where(op => DeviceShape.Text(op, "op") is "insert_rule" or "replace_rule" && DeviceShape.Text(op, "section") == "rules")
            .Select(op => DeviceShape.Get(op, "value")).OfType<JsonElement>().ToList())).ToList();
        int next = 0;
        return [.. DeviceShape.List(config.Config, "rules").Select((rule, i) =>
        {
            if (added.LastOrDefault(a => a.Rules.Any(r => JsonElement.DeepEquals(r, rule))).Overlay is { } overlay) return new RuleOrigin(i, rule, null, overlay);
            int at = file.FindIndex(next, r => JsonElement.DeepEquals(r, rule));
            if (at < 0) return new(i, rule, null, null);
            next = at + 1;
            return new(i, rule, at, null);
        })];
    }
}

/// <summary>Connections that would go another way after a change.</summary>
public static class RouteText
{
    private static string Outcome(KernelStore store, RouteOutcome o) => o.Reject is { } reject ? reject == RejectMethod.Drop ? "丢弃" : Words.Blocked : o.Outbound is { } to ? store.Summary.Label(to) : o.Unresolved == true ? "要先解析域名" : "—";

    public static string Count(RoutePreview p) => p.Flows == 0 ? "没有可以比较的连接" : p.Changed.Count == 0 ? $"{Format.Count(p.Flows)} 条连接的走向都不变" : $"{Format.Count(p.Flows)} 条连接中，{Format.Count((ulong)p.Changed.Count)} 条走向会改变";

    /// <summary>`www.example.com`, `代理 → 直连`, the ones that come up most first.</summary>
    public static IReadOnlyList<(string What, string Change, int Times)> Changes(KernelStore store, RoutePreview p) =>
        [.. p.Changed.GroupBy(c => (What: c.Domain ?? FlowRow.Split(c.Destination).Host, Change: $"{Outcome(store, c.Before)} → {Outcome(store, c.After)}"))
            .Select(g => (g.Key.What, g.Key.Change, g.Count())).OrderByDescending(g => g.Item3)];
}

/// <summary>How a rule set is doing, in words.</summary>
public static class RuleSetText
{
    public static bool Failed(RuleSetStatus s) => s.Result == RuleSetResult.Failed && !Freshness.UsingCache(s.Code, s.UpdatedAtMs);

    private static (ulong Domains, ulong Addresses) Counts(RuleSetStatus s) => s.Items is { } i ? (i.Domain + i.DomainSuffix + i.DomainKeyword + i.DomainRegex, i.IpCidr + i.SourceIpCidr) : default;

    /// <summary>What rule sets are: `远程 · 域名`, `本地 · IP`, `远程 · 域名和 IP`; null for none.</summary>
    public static string? Kind(IReadOnlyList<RuleSetStatus> sets)
    {
        if (sets.Count == 0) return null;
        bool remote = sets.Any(s => s.Type != RuleSetType.Local), local = sets.Any(s => s.Type == RuleSetType.Local), domains = sets.Any(s => Counts(s).Domains > 0), addresses = sets.Any(s => Counts(s).Addresses > 0);
        return Words.Join(remote && local ? "远程和本地" : remote ? "远程" : "本地", domains && addresses ? "域名和 IP" : domains ? "域名" : addresses ? "IP" : null);
    }

    /// <summary>`远程 · 域名 · 12,480 条`.</summary>
    public static string Line(RuleSetStatus s)
    {
        var (domains, addresses) = Counts(s);
        ulong count = domains + addresses > 0 ? domains + addresses : s.Entries;
        return Words.Join(Kind([s]), count > 0 ? $"{Format.Count(count)} 条" : null);
    }

    /// <summary>Why the last download failed.</summary>
    private static string Failure(RuleSetStatus s) => ReasonText.Of(s.Code, s.Params, s.Category is { } c ? ConclusionText.Failure(c.Name()) ?? s.Error ?? "" : s.Error ?? "");

    /// <summary>`3 小时前更新`, `更新失败：连不上`.</summary>
    public static string Updated(RuleSetStatus s, ulong now) => Failed(s) ? $"更新失败：{Failure(s)}" : Freshness.CachedDownload(s.Code, s.UpdatedAtMs, now) is { } note ? note : s.UpdatedAtMs is { } at ? $"{Format.Ago(at, now)}更新" : s.Type == RuleSetType.Local ? "" : "等待第一次下载";
}

/// <summary>What the kernel says about where a destination goes.</summary>
/// <param name="Rule">The place of the rule that decides; null for the default or an inferred one.</param>
/// <param name="Decided">Whether it came to a decision.</param>
public sealed record RouteAnswer(string Destination, int? Rule, bool Decided, IReadOnlyList<string> Way, bool Rejected, string? Note)
{
    /// <summary>A rule goes by the address, which was not asked for: a name is sent to DNS only when the user says so.</summary>
    public bool Unresolved { get; private init; }
    /// <summary>The rule that waits for more than the destination says.</summary>
    public int? Waits { get; private init; }

    public static RouteAnswer Of(JsonElement record)
    {
        var trace = DeviceShape.Get(record, "trace");
        var decision = DeviceShape.Get(trace, "decision");
        var route = DeviceShape.Get(record, "route");
        var way = DeviceShape.List(route, "chain").Select(RuleText.Plain).ToList();
        if (DeviceShape.Text(route, "outbound") is { } outbound && way.LastOrDefault() != outbound) way.Add(outbound);
        bool rejected = DeviceShape.Get(DeviceShape.Get(decision, "action"), "reject") is not null;
        string? note = DeviceShape.Text(route, "error") ?? DeviceShape.Text(record, "pending") switch { null => null, "resolve" => "待解析域名", _ => "待识别域名" };
        if (note is null && DeviceShape.Get(record, "resolution") is { } resolution)
        {
            var addresses = DeviceShape.List(DeviceShape.Get(resolution, "result"), "addresses").Select(RuleText.Plain).ToList();
            note = addresses.Count > 0 ? string.Join(L.Get("ListSeparator"), addresses) : null;
        }
        return new(DeviceShape.Text(record, "destination") ?? "", DeviceShape.Get(decision, "rule") is { ValueKind: JsonValueKind.Number } rule ? rule.GetInt32() : null,
            decision is not null, way, rejected, note)
        {
            Unresolved = DeviceShape.Text(record, "pending") == "resolve",
            Waits = DeviceShape.Text(record, "pending") is null ? null
                : DeviceShape.List(trace, "events").Where(e => DeviceShape.Text(e, "event") == "requested").Select(e => DeviceShape.Get(e, "rule") is { ValueKind: JsonValueKind.Number } at ? at.GetInt32() : (int?)null).LastOrDefault(),
        };
    }
}
