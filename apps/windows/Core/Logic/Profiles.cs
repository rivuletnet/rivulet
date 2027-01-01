using System.Security.Cryptography;
using System.Text;
using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>A configuration's text, its history and what differs between two, in words.</summary>
public static class ConfigText
{
    /// <summary>
    /// What the kernel keeps of the change that made a generation. A later one that changed
    /// nothing, or only settings of the device, takes its place under its own number and still
    /// says what the first changed.
    /// </summary>
    /// <param name="history">Oldest first, as the kernel lists it.</param>
    public static HistoryEntry? Made(IReadOnlyList<HistoryEntry> history, ulong generation, HistorySource? source)
    {
        int at = history.TakeWhile(e => e.Generation < generation).Count();
        // Before the first, it may be one no longer kept.
        if (at == history.Count || history[at] is not { } entry || at == 0 && entry.Generation != generation) return null;
        return entry.Source == source || source is null && entry.Generation == generation || (entry.Source, source) == (HistorySource.HandBack, HistorySource.Write) ? entry : null;
    }

    private static readonly JsonDocumentOptions Jsonc = new() { AllowTrailingCommas = true, CommentHandling = JsonCommentHandling.Skip };
    private static readonly JsonSerializerOptions Indented = new() { WriteIndented = true, NewLine = "\n", Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping };

    /// <summary>JSONC text as an object, without its comments; null when it is not one.</summary>
    public static JsonElement? Parse(string text)
    {
        try
        {
            using var document = JsonDocument.Parse(text, Jsonc);
            if (document.RootElement.ValueKind != JsonValueKind.Object) return null;
            // The raw text of an element has the comments still, and is read again as JSON.
            return JsonSerializer.SerializeToElement(document.RootElement);
        }
        catch (JsonException)
        {
            return null;
        }
    }

    public static string Pretty(JsonNode node) => node.ToJsonString(Indented) + "\n";

    /// <summary>Whether two texts say different things; the newline an editor adds or drops at the end does not count.</summary>
    public static bool Differs(string a, string b) => a.ReplaceLineEndings("\n").TrimEnd('\n') != b.ReplaceLineEndings("\n").TrimEnd('\n');

    public static string Digest(string text) => Convert.ToHexStringLower(SHA256.HashData(Encoding.UTF8.GetBytes(text)));

    /// <summary>What made a version.</summary>
    public static string Source(HistorySource? source) => source switch
    {
        HistorySource.Startup => L.Get("Start"),
        HistorySource.StartupChanged => L.Get("ConfigurationChangedAtStartup"),
        HistorySource.Apply => L.Get("ReloadConfigurationFile"),
        HistorySource.Write => L.Get("ChangedTheConfigurationFile"),
        HistorySource.Rollback => L.Get("RestoredEarlierVersion"),
        HistorySource.OverlayAdded => Words.Word("state_store.overlays"),
        HistorySource.OverlayRemoved => L.F("UndidOverlays", Words.Word("state_store.overlays")),
        HistorySource.OverlayExpired => L.F("ExpiredOverlays", Words.Word("state_store.overlays")),
        HistorySource.ManagedUpdate => L.Get("SubscriptionUpdate"),
        HistorySource.FollowUpdate => L.Get("FollowedConfigurationUpdate"),
        HistorySource.Takeover => L.Get("SwitchedToCustom"),
        HistorySource.HandBack => L.Get("ResumedFollowingProvider"),
        HistorySource.Conversion => L.Get("ConvertedLegacyFormat"),
        HistorySource.Device => L.Get("LocalSettings"),
        HistorySource.ProfileSwitch => L.Get("SwitchConfiguration"),
        _ => L.Get("Applied"),
    };

    /// <summary>Who made a version, when that says more than how.</summary>
    public static string? Who(HistoryEntry e) => e.Actor == "startup" ? null : LogWords.Who(e.Actor, e.Account) is { } who && who != Source(e.Source) ? who : null;

    private static readonly string Same = L.Get("NoEffectiveChanges");

    private static string Said(string key, params IEnumerable<(string, string)> values) => Words.Text(TextTable.Message, key, values.ToDictionary(v => v.Item1, v => v.Item2));

    /// <summary>
    /// A version in two lines: what it changed, then how it was made. Which configuration came
    /// into use, whose the rules became and what a temporary change is for say more than which
    /// parts of it differ.
    /// </summary>
    public static (string Title, string Detail) Version(HistoryEntry e)
    {
        string changes = Changes(e), source = Source(e.Source), temporary = Words.Word("state_store.overlays");
        string? Notes(string key) => (e.Ended ?? []).Select(o => o.Note).OfType<string>().ToList() is { Count: > 0 } notes ? string.Join(L.Get("Comma"), notes.Select(n => Said(key, [("note", n)]))) : null;
        (string, string?) said = e switch
        {
            { Switched: true, Profile: { } profile } => (Said("history_switched", [("profile", profile)]), e.Source == HistorySource.ProfileSwitch ? null : source),
            { Source: HistorySource.Takeover or HistorySource.HandBack } => (source, changes == Same ? null : changes),
            { Source: HistorySource.OverlayAdded } when e.Overlays is [.., { Note: { } note }] => (note, temporary),
            { Source: HistorySource.OverlayRemoved } when Notes("history_overlay_undone") is { } undone => (undone, temporary),
            { Source: HistorySource.OverlayExpired } when Notes("history_overlay_expired") is { } expired => (expired, temporary),
            _ => (changes, source),
        };
        return (said.Item1, Words.Join(said.Item2, Who(e)));
    }

    /// <summary>The same of a version of a configuration's own. The first is all of the file as it was found, when it was written, came into use or the kernel started.</summary>
    /// <param name="first">There is none before it.</param>
    public static (string Title, string Detail) Kept(HistoryEntry e, bool first)
    {
        if (first && e.Source is (null or HistorySource.Startup or HistorySource.ProfileSwitch)) return (L.Get("InitialContents"), "");
        return e.Source is null ? (Changes(e), Source(HistorySource.Write)) : Version(e);
    }

    /// <summary>Whether a version tells more than that something was applied.</summary>
    public static bool Says(HistoryEntry e) => e.Source is not (HistorySource.Startup or HistorySource.StartupChanged or HistorySource.Device) && (e.Switched == true || Changes(e) != Same);

    /// <summary>What a version changed, in a line: `新增 hk-2，example.com 改走 直连`.</summary>
    public static string Changes(HistoryEntry e)
    {
        var (o, p) = (new List<string>(), e.Changes);
        if (e.Switched == true) o.Add(e.Profile is { } profile ? Said("history_switched", [("profile", profile)]) : Source(HistorySource.ProfileSwitch));
        o.AddRange(p.Items.Where(i => i.Kind == HistoryKind.Subscription).Select(SourceSaid));
        foreach (var (change, verb) in new[] { (HistoryVerb.Added, Words.Reason("component.added")), (HistoryVerb.Modified, L.Get("EditAction")), (HistoryVerb.Removed, L.Get("Exclude")) })
        {
            var items = p.Items.Where(c => c.Change == change && c.Kind is not (HistoryKind.Rule or HistoryKind.Subscription)).ToList();
            ulong count = items.Aggregate(0UL, (sum, c) => sum + c.Count);
            if (count > 0) o.Add($"{verb} {string.Join(L.Get("ListSeparator"), items.SelectMany(c => c.Names).Take(3))}" + (count > 3 ? L.F("TotalSuffix", count) : ""));
        }
        var rules = p.Items.Where(i => i.Kind == HistoryKind.Rule).SelectMany(RulesSaid).ToList();
        o.AddRange(rules);
        foreach (var note in p.RuleNotes ?? [])
        {
            string key = note.First == note.Last ? "history_rule_note" : note.Below == true ? "history_rule_footer" : "history_rule_heading";
            o.Add(Said(key, [("first", (note.First + 1).ToString(System.Globalization.CultureInfo.InvariantCulture)), ("last", (note.Last + 1).ToString(System.Globalization.CultureInfo.InvariantCulture))]));
        }
        if (p.RulesMoved) o.Add(Said("history_rules_moved"));
        else if (p.RouteRulesChanged && rules.Count == 0) o.Add(L.Get("RoutingRulesChanged"));
        if (p.Final is { } target) o.Add(Said("history_final", [("outbound", Nodes.Label(target))]));
        else if (p.RouteSettingsChanged) o.Add(L.Get("RoutingSettingsChanged"));
        if (p.DnsRulesChanged || p.DnsSettingsChanged) o.Add(L.Get("DNSChanged"));
        if (p.SubscriptionsChanged && !p.Items.Any(i => i.Kind == HistoryKind.Subscription)) o.Add(ConfigContents.Title(ConfigPart.Subscriptions) + L.Get("Changed"));
        if (p.LatencyTestChanged) o.Add(L.Get("TestSettingsChanged"));
        if (p.ControlChanged) o.Add(L.Get("ControlInterfaceSettingsChanged"));
        o.AddRange((e.Changed ?? []).Select(l => l switch
        {
            HistoryLayer.Device => L.Get("LocalSettingsChanged"),
            HistoryLayer.Overlays => Words.Word("state_store.overlays") + L.Get("Changed"),
            HistoryLayer.BaseDir => L.Get("RuleSetDirectoryChanged"),
            HistoryLayer.Managed => L.Get("SubscriptionURLChanged"),
            _ => L.Get("ConfigurationChanged"),
        }).Distinct());
        return o.Count == 0 ? Same : string.Join(L.Get("Comma"), o);
    }

    /// <summary>`加了「远山网络」的 6 个节点`.</summary>
    private static string SourceSaid(HistoryChange c) =>
        Said($"history_source_{c.Change.Name()}" + (c.Nodes is null && c.Change != HistoryVerb.Modified ? "/unknown" : ""),
            [("name", string.Join(L.Get("QuoteSeparator"), c.Names)), ("count", (c.Nodes ?? 0).ToString(System.Globalization.CultureInfo.InvariantCulture))]);

    /// <summary>What became of rules: of a few each, of more how many.</summary>
    private static IEnumerable<string> RulesSaid(HistoryChange c) =>
        c.Count > Each || c.Rules is not { Count: > 0 } rules ? [Said($"history_rules_{c.Change.Name()}", [("count", c.Count.ToString(System.Globalization.CultureInfo.InvariantCulture))])] : rules.Select(r => RuleSaid(c.Change, r));

    private const ulong Each = 2;

    /// <summary>`example.com 改走 直连`.</summary>
    private static string RuleSaid(HistoryVerb change, HistoryRule r)
    {
        (string, string) what = ("what", RuleText.Brief(r));
        return change is HistoryVerb.Added or HistoryVerb.Modified
            ? r.Rejects == true || r.To == "block" ? Said("history_rule_blocked", [what]) : r.To is { } to ? Said("history_rule_to", [what, ("outbound", Nodes.Label(to))]) : Said("history_rule_modified", [what])
            : Said($"history_rule_{change.Name()}", [what]);
    }

    public static string? Format(ConfigImportFormat? format) => format switch
    {
        ConfigImportFormat.Rivulet => "Rivulet", ConfigImportFormat.Clash => "Clash", ConfigImportFormat.SingBox => "sing-box", ConfigImportFormat.Surge => "Surge", _ => null,
    };
}

/// <summary>A change to look at among the versions: what made a generation, or began or ended a temporary change.</summary>
/// <param name="Switched">The configuration that was switched to, at <paramref name="AtMs"/>.</param>
public sealed record VersionAim(ulong Generation, HistorySource? Source, ulong? Overlay = null, string? Switched = null, ulong AtMs = 0)
{
    public static VersionAim? Of(TimelineEntry entry) => entry.Event switch
    {
        Event.ConfigApplied { Data: var c } => new(c.Generation, c.Source),
        Event.ProfileChanged { Data.Name: var name } => new(0, HistorySource.ProfileSwitch, Switched: name, AtMs: entry.AtMs),
        Event.OverlayAdded { Data.Id: var id } => new(0, HistorySource.OverlayAdded, id),
        Event.OverlayRemoved { Data.Id: var id } => new(0, HistorySource.OverlayRemoved, id),
        Event.OverlayExpired { Data.Id: var id } => new(0, HistorySource.OverlayExpired, id),
        Event.OverlayInvalidated { Data.Overlay.Id: var id } => new(0, null, id),
        _ => null,
    };

    /// <param name="history">Oldest first, as the kernel lists it.</param>
    public HistoryEntry? In(IReadOnlyList<HistoryEntry> history) => Switched is { } name ? history.LastOrDefault(e => e.Switched == true && e.Profile == name && e.AppliedAtMs <= AtMs)
        : Overlay is not { } id ? ConfigText.Made(history, Generation, Source)
        : Source == HistorySource.OverlayAdded ? history.FirstOrDefault(e => e.Source == Source && e.Overlays?.Any(o => o.Id == id) == true)
        : history.LastOrDefault(e => e.Ended?.Any(o => o.Id == id) == true || e.Invalidated?.Any(i => i.Id == id) == true);
}

/// <summary>The parts a configuration is made of.</summary>
public enum ConfigPart { Subscriptions, Nodes, Groups, Rules, RuleSets, Dns, Endpoints, Final, Managed, Other }

/// <summary>How many of a part a configuration has, and some of their names.</summary>
public sealed record ConfigCount(ConfigPart Part, int Count, string Names);

public static class ConfigContents
{
    public static string Title(ConfigPart part) => part switch
    {
        ConfigPart.Subscriptions => L.Get("NodeSources"), ConfigPart.Nodes => L.Get("Nodes"), ConfigPart.Groups => L.Language == "zh" ? Words.Kind(ConclusionObjectKind.Group) : L.Get("Groups"), ConfigPart.Rules => L.Get("Rules"),
        ConfigPart.RuleSets => L.Get("RuleSets"), ConfigPart.Dns => "DNS", ConfigPart.Endpoints => L.Get("NetworkEndpoints"), ConfigPart.Final => L.Get("DefaultOutbound"), ConfigPart.Managed => L.Get("SubscriptionURL"), _ => L.Get("OtherSettings"),
    };

    internal static string Key(ConfigPart part) => part switch
    {
        ConfigPart.Subscriptions => "subscriptions", ConfigPart.Nodes => "nodes", ConfigPart.Groups => "groups", ConfigPart.Rules => "rules", ConfigPart.RuleSets => "rule_sets",
        ConfigPart.Dns => "dns", ConfigPart.Endpoints => "endpoints", ConfigPart.Final => "final", ConfigPart.Managed => "managed", _ => "",
    };

    /// <param name="brought">How many nodes a subscription brought: they are the configuration's as much as those it lists.</param>
    /// <param name="provider">The one that supplies the whole of it, a source as well.</param>
    public static IReadOnlyList<ConfigCount> Of(JsonElement config, Catalog catalog, Func<string, int>? brought = null, string? provider = null)
    {
        ConfigCount Count(ConfigPart part, bool names, Func<JsonElement, bool>? keep = null)
        {
            var items = DeviceShape.List(config, Key(part)).Where(keep ?? (_ => true)).ToList();
            return new(part, items.Count, names ? string.Join(L.Get("ListSeparator"), items.Select(i => DeviceShape.Text(i, "name")).Where(n => n is not null).Take(4)) : "");
        }
        var own = Count(ConfigPart.Nodes, false, n => catalog.RoleOf(DeviceShape.Text(n, "type") ?? "") == Role.Node);
        var sources = Count(ConfigPart.Subscriptions, true);
        return
        [
            provider is null ? sources : sources with { Count = sources.Count + 1, Names = sources.Count == 0 ? provider : L.F("SourcePair", provider, sources.Names) },
            own with { Count = own.Count + DeviceShape.List(config, "subscriptions").Sum(s => brought?.Invoke(DeviceShape.Text(s, "name") ?? "") ?? 0) },
            Count(ConfigPart.Groups, true), Count(ConfigPart.Rules, false), Count(ConfigPart.RuleSets, true),
            new(ConfigPart.Dns, DeviceShape.List(DeviceShape.Get(config, "dns"), "servers").Count(), ""),
            Count(ConfigPart.Endpoints, true),
        ];
    }
}

/// <summary>A configuration that something shown for a moment says is in use, and the one that was when it was said.</summary>
public sealed class SaidInUse(string name, string? now)
{
    private bool _seen = name == now;

    /// <summary>Whether it no longer is, with the one in use as last read. One read before it came into use says nothing.</summary>
    public bool Over(string? now)
    {
        if (name == now) _seen = true;
        return _seen && name != now;
    }
}

/// <summary>New configurations made from the one in use and what an import converted.</summary>
public static class ImportPlan
{
    /// <summary>What a provider supplies; a managed file must not have it.</summary>
    private static readonly string[] Supplied = ["nodes", "groups", "subscriptions", "rules", "final", "rule_sets", "dns"];

    private static JsonObject Own(JsonElement file, params IEnumerable<string> without)
    {
        var o = file.ValueKind == JsonValueKind.Object ? JsonNode.Parse(file.GetRawText())!.AsObject() : [];
        foreach (string key in Supplied.Concat(without).Concat(["managed", "follow", "$schema"])) o.Remove(key);
        return o;
    }

    /// <summary>This device's own settings and nothing that routes: everything goes direct.</summary>
    public static string Blank(JsonElement file)
    {
        var o = Own(file);
        o["final"] = "direct";
        return ConfigText.Pretty(o);
    }

    /// <summary>What is in effect of a configuration that follows another device, as one that works where that device is unknown.</summary>
    public static string Standalone(JsonElement effective)
    {
        var o = JsonNode.Parse(effective.GetRawText())!.AsObject();
        o.Remove("follow");
        return ConfigText.Pretty(o);
    }

    /// <summary>This device's own settings with the converted parts.</summary>
    public static string Once(JsonElement file, ConfigImportFragment f)
    {
        var o = Own(file);
        void List(string key, IReadOnlyList<JsonElement> items)
        {
            if (items.Count > 0) o[key] = new JsonArray([.. items.Select(i => JsonNode.Parse(i.GetRawText()))]);
        }
        List("nodes", f.Nodes);
        List("groups", f.Groups);
        List("subscriptions", f.Subscriptions);
        List("rules", f.Rules);
        List("rule_sets", f.RuleSets);
        o["final"] = f.Final;
        if (f.Dns is { ValueKind: not (JsonValueKind.Null or JsonValueKind.Undefined) } dns) o["dns"] = JsonNode.Parse(dns.GetRawText());
        return ConfigText.Pretty(o);
    }

    /// <summary>Bare nodes into a group of the file, as patch operations: the rest of it, with its comments, stays as it is.</summary>
    /// <param name="group">An existing group, or a new one's name.</param>
    /// <param name="taken">Every name in use.</param>
    /// <param name="decide">Whether traffic goes to the group where nothing decides yet where it goes.</param>
    public static string AddNodes(JsonElement file, IReadOnlyList<JsonElement> nodes, string group, HashSet<string> taken, bool decide = true)
    {
        var ops = new JsonArray();
        if (!FollowedFile.Follows(file) && ComponentChange.Find(file, "groups", group) is null)
        {
            group = GroupName(group, nodes, taken);
            taken.Add(group);
        }
        var members = new List<string>();
        foreach (var node in nodes)
        {
            string name = Unique(DeviceShape.Text(node, "name") ?? "node", taken);
            taken.Add(name);
            members.Add(name);
            var value = JsonNode.Parse(node.GetRawText())!;
            value["name"] = name;
            ops.Add(Put("nodes", name, value));
        }
        More(file, group, "members", members, ops, decide);
        return ops.ToJsonString();
    }

    /// <summary>A node list's address as a source the kernel keeps up to date. It has a group of its own name.</summary>
    /// <param name="group">The source's name, or an existing group that takes its nodes as well.</param>
    /// <param name="alone">Whether it is only added: to an existing group without one of its own, and where traffic goes stays as it is.</param>
    public static string AddSource(JsonElement file, string url, string group, HashSet<string> taken, string? called = null, bool alone = false)
    {
        string name = SourceName(taken, url, called);
        var source = Source(name, url);
        if (alone && group != name) source["create_group"] = false;
        var ops = new JsonArray { Put("subscriptions", name, source) };
        More(file, group, "subscriptions", group == name ? [] : [name], ops, !alone);
        return ops.ToJsonString();
    }

    /// <summary>Whether a configuration follows the one at an address as a whole.</summary>
    public static bool Follows(JsonElement file, string url) => DeviceShape.Get(file, "managed") is { ValueKind: JsonValueKind.Object } managed && DeviceShape.Text(managed, "url") == url;

    /// <summary>The subscription that downloads from an address already.</summary>
    public static string? Source(JsonElement file, string url) => DeviceShape.List(file, "subscriptions").FirstOrDefault(s => DeviceShape.Text(s, "url") == url) is { ValueKind: JsonValueKind.Object } s ? DeviceShape.Text(s, "name") : null;

    /// <summary>The group nodes of a text go into.</summary>
    public const string NewGroup = "导入的节点";

    /// <summary>Keep the names from links available to their nodes.</summary>
    internal static string GroupName(string name, IReadOnlyList<JsonElement> nodes, IReadOnlySet<string> taken) =>
        Unique(name, new HashSet<string>(taken.Concat(nodes.Select(n => DeviceShape.Text(n, "name")).OfType<string>())));

    /// <summary>What the provider calls it, else `airport` for `sub.airport.example`, or the IP address, as long as nothing has that name.</summary>
    public static string SourceName(IReadOnlySet<string> taken, string url, string? called = null)
    {
        if (called is { Length: > 0 })
        {
            // The kernel's names have 64 bytes at most.
            while (Encoding.UTF8.GetByteCount(called) > 60) called = called[..^(char.IsLowSurrogate(called[^1]) ? 2 : 1)];
            return Numbered(called, taken);
        }
        string host = Uri.TryCreate(url, UriKind.Absolute, out var u) ? u.Host.Trim('[', ']') : "";
        string[] parts = u?.HostNameType == UriHostNameType.Dns ? host.Split('.') : [host];
        return Numbered(parts.Length > 1 ? parts[^2] : parts[0] is { Length: > 0 } name ? name : "source", taken);
    }

    /// <summary>As the kernel numbers a subscription whose name is taken.</summary>
    private static string Numbered(string name, IReadOnlySet<string> taken) => taken.Contains(name) ? Enumerable.Range(2, taken.Count + 1).Select(i => $"{name} ({i})").First(n => !taken.Contains(n)) : name;

    private static JsonObject Source(string name, string url) => new() { ["type"] = "remote", ["name"] = name, ["url"] = url };
    private static JsonObject Put(string section, string name, JsonNode value) => new() { ["op"] = "upsert", ["section"] = section, ["name"] = name, ["value"] = value };

    /// <summary>Puts more into a group, there or new. What follows another device's configuration only adds to a group of that one.</summary>
    private static void More(JsonElement file, string group, string key, IReadOnlyList<string> more, JsonArray ops, bool decide)
    {
        if (FollowedFile.Follows(file))
        {
            foreach (var op in FollowedFile.Into(file, key, more, new Dictionary<string, bool> { [group] = true })) ops.Add(op);
            return;
        }
        if (more.Count > 0) ops.Add(Into(file, group, key, more));
        if (decide) Decide(file, group, ops);
    }

    /// <summary>The group with more in one of its lists, or a new one.</summary>
    private static JsonObject Into(JsonElement file, string group, string key, IEnumerable<string> more)
    {
        var there = DeviceShape.List(file, "groups").FirstOrDefault(g => DeviceShape.Text(g, "name") == group);
        JsonObject changed = there.ValueKind == JsonValueKind.Object ? JsonNode.Parse(there.GetRawText())!.AsObject() : new() { ["name"] = group };
        var list = changed["members"]?.AsArray() ?? [];
        foreach (string m in more) list.Add(key == "subscriptions" ? new JsonObject { ["subscription"] = m } : (JsonNode)m);
        changed["members"] ??= list;
        return Put("groups", group, changed);
    }

    /// <summary>Where nothing decides yet where traffic goes, it goes to the group; else that stays the user's.</summary>
    private static void Decide(JsonElement file, string group, JsonArray ops)
    {
        if (!DeviceShape.List(file, "rules").Any() && DeviceShape.Text(file, "final") is null or "direct")
            ops.Add(new JsonObject { ["op"] = "set", ["section"] = "final", ["value"] = group });
    }

    public static string Unique(string name, IReadOnlySet<string> taken)
    {
        string o = name;
        for (int i = 2; taken.Contains(o); i++) o = $"{name} {i}";
        return o;
    }

    /// <summary>The provider without its path, which may carry a key.</summary>
    public static string Host(string url) => Uri.TryCreate(url, UriKind.Absolute, out var u) && u.Host.Length > 0 ? u.Host : L.Get("SubscriptionURL");

    /// <summary>What the kernel calls the configuration it is started with while that has no name.</summary>
    public const string First = "默认";

    /// <summary>1 to 100 bytes that can be a file's name on every system.</summary>
    public static bool Allowed(string name) => name.Trim() is { Length: > 0 } t && t[0] != '.' && t != First && Encoding.UTF8.GetByteCount(t) <= 100 && !t.Any(c => char.IsControl(c) || "/\\:*?\"<>|".Contains(c));

    /// <summary>A name for a new configuration out of a file's name, a host or a format, not taken yet.</summary>
    /// <param name="or">What to call it when nothing is left of that.</param>
    public static string Name(string from, IReadOnlySet<string> taken, string or = "")
    {
        static string Clean(string s)
        {
            string name = string.Concat(s.Where(c => !char.IsControl(c) && !"/\\:*?\"<>|".Contains(c))).Trim().TrimStart('.');
            while (Encoding.UTF8.GetByteCount(name) > 90) name = name[..^1];
            return name == First ? "" : name;
        }
        return Unique(new[] { Clean(from), Clean(or) }.FirstOrDefault(n => n.Length > 0) ?? "导入的配置", taken);
    }

    /// <summary>What could not be taken: what it is and where, and why.</summary>
    /// <param name="nodesOnly">Only the nodes were asked for: of the rest nothing is missed.</param>
    public static IReadOnlyList<(string What, string Why)> Left(ConfigImportReport report, bool nodesOnly = false)
    {
        if (nodesOnly) report = report with { Items = [.. report.Items.Where(i => i.Kind == "node")], GeoRules = [] };
        var geo = report.GeoRules.Select(r => r.Location).ToHashSet();
        return
        [
            .. report.Items.Where(i => i.Status == ConfigImportStatus.Skipped && !geo.Contains(i.Location)).Select(i => ($"{Kind(i.Kind)} {i.Name ?? i.Location}", ReasonText.Of(i.Code, i.Params, i.Reason))),
            .. report.GeoRules.Select(r => (r.Rule, ReasonText.Of(r.Code, r.Params, r.Reason))),
        ];
    }

    private static string Kind(string kind) => kind switch
    {
        "node" => Words.Node, "group" => Words.Kind(ConclusionObjectKind.Group), "rule" => Words.Rule, "subscription" => L.Get("NodeSources"), "setting" => L.Get("Settings"),
        "rule_set" or "rule-provider" => Words.RuleSet, "dns" => "DNS", _ => kind,
    };
}
