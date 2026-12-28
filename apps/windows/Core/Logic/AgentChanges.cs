using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// What a coding agent changed (`agent.changes`), in words: `Claude Code 改了 2 条规则`, and
/// what else under it. Nothing the user did is among them.
/// </summary>
public static class AgentText
{
    /// <summary>The agent's name: the ones the command line knows, else the one it gave.</summary>
    public static string Name(string? actor) => string.IsNullOrEmpty(actor) ? "Agent" : Known(actor) ?? actor;

    /// <summary>The name of an agent the command line knows by what it signs with; null for anyone else.</summary>
    public static string? Known(string actor) => TextTable.Word.GetValueOrDefault("agent." + actor);

    public static string Title(AgentChange c) => $"{Name(c.Actor)} {Parts(c).FirstOrDefault("改了配置文件")}";

    /// <summary>Why it does not hold any more, if so, and what it changed besides what the title says.</summary>
    public static string? Detail(AgentChange c) =>
        Words.Join([c.TakenBack is { } gone ? ReasonText.Of(gone) : null, .. Parts(c).Skip(1)]) is { Length: > 0 } rest ? rest : null;

    private static List<string> Parts(AgentChange c)
    {
        var o = new List<string>();
        if (c.Profile is { } profile) o.Add($"换用配置「{profile}」");
        o.AddRange((c.Sections ?? []).Select(s => "改了" + Section(s)));
        if (c.File == true && o.Count == 0) o.Add("改了配置文件");
        o.AddRange((c.Temporary ?? []).Select(s => "临时改了" + Section(s)));
        if (c.RemovedOverlays is > 0 and var removed) o.Add($"撤销了 {removed} 项{Words.Word("state_store.overlays")}");
        if (c.Standby is { } standby) o.Add(standby ? "让内核待机" : "结束了待机");
        if (c.Capture is { } capture) o.Add(Capture(capture));
        if (c.Mode is { } mode) o.Add($"切到{Words.Mode(mode)}模式");
        if (c.Selections is [var one]) o.Add($"把「{one.Group}」换到「{one.Member}」");
        else if (c.Selections is { Count: > 1 } several) o.Add($"换了 {several.Count} 个组的节点");
        if (c.Device is { Count: > 0 }) o.Add("改了本机设置");
        return o;
    }

    private static string Capture(CaptureSettings c)
    {
        string ways = string.Join("和 ", new[] { c.SystemProxy ? Words.SystemProxy : null, c.Tun ? Words.Tun : null }.OfType<string>());
        return ways.Length == 0 ? "关闭了接管" : "打开了" + ways;
    }

    /// <summary>` 2 条规则`, ` DNS`: with the space a number or a Latin word takes after Chinese.</summary>
    private static string Section(SectionChange s) => s.Section switch
    {
        Control.Section.Nodes => $" {s.Changed} 个节点",
        Control.Section.Groups => $" {s.Changed} 个组",
        Control.Section.Subscriptions => $" {s.Changed} 个节点来源",
        Control.Section.Endpoints => $" {s.Changed} 个网络端点",
        Control.Section.RuleSets => $" {s.Changed} 个规则集",
        Control.Section.Rules => $" {s.Changed} 条规则",
        Control.Section.Final => "默认去向",
        Control.Section.Dns => " DNS",
        Control.Section.Managed => "订阅地址",
        Control.Section.LatencyTest => "测速设置",
        _ => "其他设置",
    };
}

public enum LineChange { Added, Removed, Edited }

/// <summary>An entry two configurations differ by: what a person would look for to see what was changed.</summary>
/// <param name="Section">The title over the lines of its section.</param>
/// <param name="Target">Where a rule leads, or the last resort does now.</param>
public sealed record ConfigLine(LineChange Change, string Section, string Text, string? Target = null)
{
    private static readonly ConfigPart[] Named = [ConfigPart.Nodes, ConfigPart.Groups, ConfigPart.Subscriptions, ConfigPart.Endpoints, ConfigPart.RuleSets];

    public static IReadOnlyList<ConfigLine> Between(JsonElement before, JsonElement after)
    {
        var o = new List<ConfigLine>();
        if (before.ValueKind != JsonValueKind.Object || after.ValueKind != JsonValueKind.Object) return o;
        static bool Same(JsonElement? a, JsonElement? b) => a is { } x && b is { } y ? JsonElement.DeepEquals(x, y) : a is null && b is null;
        // Entries by name: those with one keep it when edited.
        void ByName(string title, JsonElement? a, JsonElement? b, string key)
        {
            static string Name(JsonElement v) => DeviceShape.Text(v, "name") ?? "";
            List<JsonElement> old = [.. DeviceShape.List(a, key)], now = [.. DeviceShape.List(b, key)];
            var was = old.DistinctBy(Name).ToDictionary(Name);
            foreach (var v in now)
            {
                if (!was.TryGetValue(Name(v), out var earlier)) o.Add(new(LineChange.Added, title, Name(v)));
                else if (!Same(earlier, v)) o.Add(new(LineChange.Edited, title, Name(v)));
            }
            var names = now.Select(Name).ToHashSet();
            o.AddRange(old.Where(v => !names.Contains(Name(v))).Select(v => new ConfigLine(LineChange.Removed, title, Name(v))));
        }
        // Rules have no identity but their content: an edited one is one gone and one new.
        void Rules(string title, JsonElement? a, JsonElement? b, Func<JsonElement, string?> target)
        {
            List<JsonElement> old = [.. DeviceShape.List(a, "rules")], left = [.. old], now = [.. DeviceShape.List(b, "rules")];
            var fresh = new List<JsonElement>();
            foreach (var v in now)
            {
                if (left.FindIndex(x => Same(x, v)) is >= 0 and var at) left.RemoveAt(at); else fresh.Add(v);
            }
            ConfigLine Line(LineChange change, JsonElement rule) => new(change, title, RuleText.Name(rule) ?? RuleText.Summary(rule), target(rule));
            o.AddRange(fresh.Select(r => Line(LineChange.Added, r)));
            o.AddRange(left.Select(r => Line(LineChange.Removed, r)));
            if (fresh.Count + left.Count == 0 && !old.Zip(now).All(p => Same(p.First, p.Second))) o.Add(new(LineChange.Edited, title, "顺序变化"));
        }
        static string To(JsonElement config) => DeviceShape.Text(config, "final") is { } to ? Nodes.Label(to) : "—";

        Rules(ConfigContents.Title(ConfigPart.Rules), before, after, r => RuleText.Rejects(r) ? RuleText.Drops(r) ? "丢弃" : Words.Blocked : DeviceShape.Text(r, "to") is { } to ? Nodes.Label(to) : null);
        if (To(before) != To(after)) o.Add(new(LineChange.Edited, ConfigContents.Title(ConfigPart.Final), To(before), To(after)));
        foreach (var part in Named) ByName(ConfigContents.Title(part), before, after, ConfigContents.Key(part));
        var (dns, dnsNow) = (DeviceShape.Get(before, "dns"), DeviceShape.Get(after, "dns"));
        ByName("DNS", dns, dnsNow, "servers");
        Rules("DNS", dns, dnsNow, _ => null);
        void Rest(string title, JsonElement? a, JsonElement? b, IReadOnlySet<string> told)
        {
            static IEnumerable<string> Keys(JsonElement? c) => c is { ValueKind: JsonValueKind.Object } v ? v.EnumerateObject().Select(p => p.Name) : [];
            foreach (string key in Keys(a).Union(Keys(b)).Except(told).Order(StringComparer.Ordinal))
                if (!Same(DeviceShape.Get(a, key), DeviceShape.Get(b, key))) o.Add(new(LineChange.Edited, title, key));
        }
        Rest("DNS", dns, dnsNow, new HashSet<string> { "servers", "rules" });
        Rest(ConfigContents.Title(ConfigPart.Other), before, after, Named.Append(ConfigPart.Rules).Append(ConfigPart.Final).Append(ConfigPart.Dns).Select(ConfigContents.Key).ToHashSet());
        return o;
    }
}
