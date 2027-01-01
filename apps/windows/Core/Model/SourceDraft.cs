using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;
using Rivulet.Control;

namespace Rivulet;

/// <summary>A step a subscription's nodes go through after each update.</summary>
public sealed class CleaningStep
{
    public enum Kind { Include, Exclude, Rename, Dedupe, Sort }

    public Kind What { get; init; }
    public string Pattern { get; set; } = "";
    public List<(string Pattern, string Replace)> Renames { get; } = [];
    public SortOrder Order { get; set; } = SortOrder.Name;

    public CleaningStep(Kind what)
    {
        What = what;
        if (what == Kind.Rename) Renames.Add(("", ""));
    }

    public static CleaningStep? Of(ProcessStep step)
    {
        switch (step)
        {
            case ProcessStep.Include s: return new(Kind.Include) { Pattern = s.IncludeValue };
            case ProcessStep.Exclude s: return new(Kind.Exclude) { Pattern = s.ExcludeValue };
            case ProcessStep.Dedupe: return new(Kind.Dedupe);
            case ProcessStep.Sort s: return new(Kind.Sort) { Order = s.SortValue };
            case ProcessStep.Rename s:
                var o = new CleaningStep(Kind.Rename);
                o.Renames.Clear();
                o.Renames.AddRange(s.RenameValue.Select(r => (r.Pattern, r.Replace)));
                return o;
            default: return null;
        }
    }

    public ProcessStep Step => What switch
    {
        Kind.Include => new ProcessStep.Include { IncludeValue = Pattern },
        Kind.Exclude => new ProcessStep.Exclude { ExcludeValue = Pattern },
        Kind.Rename => new ProcessStep.Rename { RenameValue = [.. Renames.Select(r => new RenameRule { Pattern = r.Pattern, Replace = r.Replace })] },
        Kind.Sort => new ProcessStep.Sort { SortValue = Order },
        _ => new ProcessStep.Dedupe { DedupeValue = true },
    };

    public bool Complete => What switch { Kind.Include or Kind.Exclude => Pattern.Length > 0, Kind.Rename => Renames.Count > 0 && Renames.TrueForAll(r => r.Pattern.Length > 0), _ => true };

    public static string Title(Kind kind) => kind switch { Kind.Include => L.Get("Keep"), Kind.Exclude => L.Get("Exclude"), Kind.Rename => L.Get("RenameAction"), Kind.Dedupe => L.Get("RemoveDuplicates"), _ => L.Get("Sort") };

    /// <summary>What a step did to the last content: `去掉 4`, `改了 12`.</summary>
    public static string? Said(ProcessEffect? effect) => effect switch
    {
        ProcessEffect.Include e => L.F("Removed", e.IncludeValue),
        ProcessEffect.Exclude e => L.F("Removed", e.ExcludeValue),
        ProcessEffect.Dedupe e => L.F("Removed", e.DedupeValue),
        ProcessEffect.Rename e => L.F("ChangedCount", e.RenameValue.Changed.Count) + (e.RenameValue.Errors > 0 ? L.F("SkippedCount", e.RenameValue.Errors) : ""),
        ProcessEffect.Sort e => L.F("Moved", e.SortValue.Moved),
        _ => null,
    };
}

/// <summary>A subscription being changed. A new one comes through <see cref="ImportModel"/>.</summary>
public sealed class SourceDraft
{
    private readonly KernelStore _store;
    private readonly JsonElement _was;
    private readonly JsonObject _start;
    private readonly Dictionary<string, bool> _startMember;
    /// <summary>It is in the file, and another of its name, or none, is in effect.</summary>
    private readonly bool _idle;
    private int _asked;

    public string Original { get; }
    public JsonObject Value { get; }
    public List<CleaningStep> Steps { get; } = [];
    /// <summary>What each step did to the last content; shorter than the steps while some have not been tried.</summary>
    public IReadOnlyList<ProcessEffect> Effects { get; private set; } = [];
    public string? PreviewError { get; private set; }
    /// <summary>For one added to a configuration that follows another device's: whether each group takes its nodes.</summary>
    public Dictionary<string, bool> TakenBy { get; } = [];

    public event Action? Previewed;

    private SourceDraft(KernelStore store, string original, JsonObject value, JsonElement was)
    {
        (_store, Original, Value, _was) = (store, original, value, was);
        Steps.AddRange(DeviceShape.List(was, "process").Select(s => CleaningStep.Of(s.Deserialize<ProcessStep>(Wire.Options)!)).OfType<CleaningStep>());
        _idle = store.WithoutEffect(FollowAdded.Subscription, original);
        if (store.Followed) TakenBy = FollowedFile.MemberOf(original, "subscriptions", store.Config!.File.Config, store.Summary.Config);
        _startMember = new(TakenBy);
        _start = Whole;
    }

    public static SourceDraft? Of(KernelStore store, string name) =>
        ComponentChange.Find(store.WithoutEffect(FollowAdded.Subscription, name) ? store.Config!.File.Config : store.Summary.Config, "subscriptions", name) is { } value ? new(store, name, FieldText.Object(value), value) : null;

    public bool IsRemote => FieldText.Text(Value["type"]) != "local";
    public string Name => FieldText.Text(Value["name"]).Trim() is { Length: > 0 } name ? name : Suggested;
    /// <summary>`airport` for `sub.airport.example`, as long as nothing has that name.</summary>
    public string Suggested
    {
        get
        {
            return WebAddress.Complete(FieldText.Text(Value["url"])) is { } url ? ImportPlan.SourceName(_store.Taken, url) : "";
        }
    }

    public void Set(string key, string text)
    {
        if (text.Trim().Length == 0 && key is not ("name" or "url" or "path")) Value.Remove(key); else Value[key] = key == "name" ? text : text.Trim();
    }

    /// <summary>Whether it has a manual group of its own name.</summary>
    public bool OwnGroup
    {
        get => Value["create_group"]?.GetValueKind() != JsonValueKind.False;
        set
        {
            if (value) Value.Remove("create_group"); else Value["create_group"] = false;
        }
    }

    private JsonObject Whole
    {
        get
        {
            var o = Value.DeepClone().AsObject();
            o["name"] = Name;
            if (IsRemote && WebAddress.Complete(FieldText.Text(o["url"])) is { } url) o["url"] = url;
            if (Steps.Count == 0) o.Remove("process"); else o["process"] = JsonSerializer.SerializeToNode(Steps.Select(s => s.Step).ToList(), Wire.Options);
            return o;
        }
    }

    public string? Problem
    {
        get
        {
            if (IsRemote && WebAddress.Problem(FieldText.Text(Value["url"])) is { } wrong) return wrong;
            if (!IsRemote && FieldText.Empty(Value["path"])) return L.Get("NoFile");
            if (Name.Length == 0 || Name.Contains('/') || Name.Any(char.IsControl)) return L.Get("ThisNameIsNotAllowed");
            if (_store.Taken.Contains(Name) && (Name != Original || _idle && ComponentChange.Names(_store.Summary.Config).Contains(Name))) return L.F("AlreadyExists", Name);
            return Steps.TrueForAll(s => s.Complete) ? null : L.Get("AStepIsMissingARegularExpression");
        }
    }

    public (string From, string To)? Renamed => Name != Original ? (Original, Name) : null;

    /// <summary>What a new name changes besides, in words.</summary>
    public IReadOnlyList<string> Follows => Renamed is var (from, _) ? ComponentChange.Mentions(from, _store.Summary.Config, _store.Catalog) : [];

    public Edit? Edit
    {
        get
        {
            var value = Whole;
            var taken = TakenBy.Where(t => _startMember[t.Key] != t.Value).ToDictionary();
            if (JsonNode.DeepEquals(value, _start) && taken.Count == 0) return null;
            string name = Name;
            bool followed = _store.Followed;
            JsonArray? On(JsonElement config, bool file)
            {
                string? original = _idle && !file ? null : Original;
                var now = original is null ? null : ComponentChange.Find(config, "subscriptions", original);
                if (original is null ? ComponentChange.Names(config).Contains(name) : now is not { } there || !JsonElement.DeepEquals(there, _was)) return null;
                if (followed && file) return FollowedFile.Save(value, "subscriptions", original, taken, config);
                // A group the other device has no more is in the file only.
                var present = taken.Where(t => ComponentChange.Find(config, "groups", t.Key) is not null).ToDictionary();
                return [.. ComponentChange.Put(value, "subscriptions", original, config), .. FollowedFile.Into(config, "subscriptions", [name], present, m => m == original ? name : m)];
            }
            return new(L.F("EditNamed", Original), view => On(view.Config, false) is { } effective ? new(effective, On(view.File.Config, true)) : null)
            {
                OverlayNote = "~ " + Original,
                Renamed = Renamed is var (from, to) ? ("subscriptions", from, to) : null,
            };
        }
    }

    /// <summary>Tries the steps on the last content: nothing is downloaded or written. Those after an unfinished one wait.</summary>
    public async Task Preview(TimeSpan? pause = null)
    {
        int asked = ++_asked;
        // Only the content of a subscription in use can be tried on.
        if (!_store.Runs) return;
        await Task.Delay(pause ?? TimeSpan.FromMilliseconds(250));
        if (asked != _asked) return;
        var steps = Steps.TakeWhile(s => s.Complete).Select(s => s.Step).ToList();
        IReadOnlyList<ProcessEffect> effects = [];
        string? error = null;
        try
        {
            if (steps.Count > 0) effects = (await _store.Connection.Call(Methods.SubscriptionPreview, new SubscriptionPreview { Name = Original, Process = steps })).Process;
        }
        catch (Exception e) when (e is RpcException or JsonException or IOException)
        {
            // Without content yet there is nothing to try them on, and nothing wrong.
            error = e is RpcException { Code: ErrorCode.NotFound } ? null : ReasonText.Of(e);
        }
        if (asked != _asked) return;
        (Effects, PreviewError) = (effects, error);
        Previewed?.Invoke();
    }
}

/// <summary>A rule set being added or changed. Its name stays: rules use it.</summary>
public sealed partial class RuleSetDraft
{
    [GeneratedRegex("://[^/?#]*@")]
    private static partial Regex UserInfo { get; }

    public static readonly IReadOnlyList<(string Key, string Title)> Formats =
    [
        ("binary", "sing-box · SRS"), ("source", "sing-box · JSON"), ("mihomo-yaml", "Mihomo · YAML"), ("mihomo-text", L.Get("MihomoText")), ("mihomo-mrs", "Mihomo · MRS"), ("surge-domain", L.Get("SurgeDomainList")),
    ];
    public static readonly IReadOnlyList<(string Key, string Title)> Behaviors = [("domain", L.Get("DomainName")), ("ipcidr", L.Get("IPRange")), ("classical", L.Get("Mixed"))];
    public static readonly IReadOnlyList<(string Key, string Title)> Intervals = [("1h", L.Get("OneHour")), ("6h", L.Get("SixHours")), ("12h", L.Get("TwelveHours")), ("1d", L.Get("Day")), ("3d", L.Get("ThreeDays")), ("7d", L.Get("SevenDays"))];
    public static readonly string Daily = L.Get("DefaultDay"), ByRules = L.Get("ByRules");

    private readonly KernelStore _store;
    private readonly JsonElement? _was;
    private readonly JsonObject _start;

    public string? Original { get; }
    public JsonObject Value { get; }

    private RuleSetDraft(KernelStore store, string? original, JsonObject value, JsonElement? was)
    {
        (_store, Original, Value, _was) = (store, original, value, was);
        _start = Whole;
    }

    public static RuleSetDraft? Of(KernelStore store, string name) =>
        ComponentChange.Find(store.Summary.Config, "rule_sets", name) is { } value ? new(store, name, FieldText.Object(value), value) : null;

    public static RuleSetDraft New(KernelStore store) => new(store, null, new() { ["type"] = "remote", ["name"] = "", ["format"] = "binary" }, null);

    /// <summary>The rules that name a set, in words: deleting it would break them.</summary>
    public static IReadOnlyList<string> Uses(KernelStore store, string name)
    {
        static bool Names(JsonElement e, string name) => e.ValueKind switch
        {
            JsonValueKind.Object => e.EnumerateObject().Any(p => p.Name == "rule_set" && (RuleText.Plain(p.Value) == name || p.Value.ValueKind == JsonValueKind.Array && p.Value.EnumerateArray().Any(v => RuleText.Plain(v) == name)) || Names(p.Value, name)),
            JsonValueKind.Array => e.EnumerateArray().Any(v => Names(v, name)),
            _ => false,
        };
        var config = store.Summary.Config;
        IEnumerable<string> In(JsonElement? holder, string title) => DeviceShape.List(holder, "rules").Select((r, i) => (r, i)).Where(x => Names(x.r, name))
            .Select(x => L.F("NumberedRuleTitle", x.i + 1, title) + (RuleText.Name(x.r) is { } named ? L.F("QuotedName", named) : ""));
        return [.. In(config, Words.Rule), .. In(DeviceShape.Get(config, "dns"), "DNS " + Words.Rule)];
    }

    public string this[string key]
    {
        get => FieldText.Text(Value[key]);
        set
        {
            if (value.Trim().Length == 0 && key != "name") Value.Remove(key); else Value[key] = value.Trim();
        }
    }

    public bool IsRemote
    {
        get => this["type"] == "remote";
        set => this["type"] = value ? "remote" : "local";
    }

    /// <summary>Whether the format does not say itself what the entries are.</summary>
    public bool NeedsBehavior => this["format"] is "mihomo-text" or "mihomo-yaml";
    public bool HasBehavior => NeedsBehavior || this["format"] == "mihomo-mrs";

    private JsonObject Whole
    {
        get
        {
            var o = Value.DeepClone().AsObject();
            foreach (string other in IsRemote ? new[] { "path" } : ["url", "update_interval", "download_detour"]) o.Remove(other);
            if (!HasBehavior) o.Remove("behavior");
            if (IsRemote && WebAddress.Complete(this["url"]) is { } url) o["url"] = url;
            return o;
        }
    }

    /// <summary>What it says, for where it cannot be changed: only what is there, in the words the fields use.</summary>
    public IEnumerable<(string Label, string Value)> Facts
    {
        get
        {
            static string Of(IReadOnlyList<(string Key, string Title)> titles, string key) => titles.FirstOrDefault(t => t.Key == key).Title ?? key;
            yield return IsRemote ? (L.Get("Address"), this["url"]) : (L.Get("FileLabel"), this["path"]);
            yield return (L.Get("Format"), Of(Formats, this["format"]));
            if (HasBehavior && this["behavior"] is { Length: > 0 } behavior) yield return (L.Get("EntryType"), Of(Behaviors, behavior));
            if (!IsRemote) yield break;
            yield return (L.Get("UpdateInterval"), this["update_interval"] is { Length: > 0 } interval ? Of(Intervals, interval) : Daily);
            yield return (L.Get("DownloadVia"), this["download_detour"] is { Length: > 0 } through ? _store.Summary.Label(through) : ByRules);
        }
    }

    public string? Problem => this["name"].Length == 0 ? L.Get("NameIsMissing")
        : Original is null && ComponentChange.Find(_store.Summary.Config, "rule_sets", this["name"]) is not null ? L.F("AlreadyExists", this["name"])
        : NeedsBehavior && this["behavior"].Length == 0 ? L.Get("SelectAnEntryType")
        : IsRemote ? WebAddress.Problem(this["url"]) ?? (UserInfo.IsMatch(WebAddress.Complete(this["url"])!) ? L.Get("AddressContainsCredentials") : null) : this["path"].Length == 0 ? L.Get("NoFile") : null;

    public Edit? Edit
    {
        get
        {
            var value = Whole;
            if (JsonNode.DeepEquals(value, _start)) return null;
            string name = this["name"];
            JsonArray? On(JsonElement config)
            {
                var there = ComponentChange.Find(config, "rule_sets", name);
                return Original is null ? there is null ? [ComponentChange.Op("upsert", "rule_sets", name, value)] : null
                    : there is { } now && JsonElement.DeepEquals(now, _was!.Value) ? [ComponentChange.Op("upsert", "rule_sets", name, value)] : null;
            }
            return new(L.F("NamedAction", (Original is null ? Words.Reason("component.added") : L.Get("EditAction")), name), view => On(view.Config) is { } effective ? new(effective, On(view.File.Config)) : null)
            { OverlayNote = (Original is null ? "+ " : "~ ") + name };
        }
    }
}
