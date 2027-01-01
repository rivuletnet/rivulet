using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>A row of the rules page: a rule, what lies between two that do not stand together, or the default at the end.</summary>
/// <param name="Origin">Null for one that is no rule.</param>
/// <param name="Place">Where the rule stands, or the one under the seam.</param>
public sealed record RuleRow(string Key, RuleOrigin? Origin, int Place, ulong? Hits = null, ulong? LastHit = null, bool Matched = false, RuleTrouble? Trouble = null)
{
    public RuleLayout.Seam? Seam { get; init; }
    /// <summary>What is written beside the rule, in one line.</summary>
    public string? Beside { get; init; }
    /// <summary>What is written right over it, and right under it, belongs to it: nothing parts them.</summary>
    public bool Over { get; init; }
    public bool Under { get; init; }
    /// <summary>Whether a line parts it from what follows.</summary>
    public bool Parted { get; init; }
    public bool IsDefault => Origin is null && Seam is null;
}

/// <summary>What the kernel found about a rule: that it never matches, or only that it matches less than it may look.</summary>
public sealed record RuleTrouble(string Words, bool Never);

/// <summary>The rules in effect with their hits, the rule sets, and changes to them.</summary>
public sealed partial class RulesModel(KernelStore store)
{
    private RouteHits? _hits;
    // What is known of each rule goes with it when rules move, until the kernel says it anew: by
    // what the rule is, see RuleLayout.
    private Dictionary<int, RuleHit> _counts = [];
    private Dictionary<int, RuleTrouble> _troubles = [];
    private IReadOnlyList<RuleSetStatus> _sets = [];
    private IReadOnlyList<RuleRow>? _shown;
    private ConfigView? _read;
    /// <summary>A rule was moved here and the kernel has not said so yet: the configuration there was.</summary>
    private ConfigView? _moving;
    private ulong _planned;
    /// <summary>What was found in that generation, until its rules are here.</summary>
    private List<RuleFinding>? _findings;
    private bool _loaded;
    private readonly HashSet<string> _updating = [];
    private int _asked, _run;
    private string _search = "";

    public event Action? Changed;

    private void Raise()
    {
        _shown = null;
        Changed?.Invoke();
    }

    /// <summary>The rules were read, and what is said of each: how often it caught something, what its sets are.</summary>
    public bool Ready => (_loaded || !Runs) && store.Config is not null;

    /// <summary>Whether it is the configuration in use, whose rules have hits and destinations to ask about.</summary>
    public bool Runs => store.Runs;
    public KernelStore Store => store;

    public string Search
    {
        get => _search;
        set => (_search, _shown) = (value, null);
    }

    public RouteAnswer? Answer { get; private set; }
    public string? Unanswered { get; private set; }
    public IReadOnlyList<RuleOrigin> Rules { get; private set; } = [];
    /// <summary>The rules as the file lays them out, by their place in effect.</summary>
    public RuleLayout Layout { get; private set; } = new();

    /// <summary>Whether a rule can be written into the configuration's file.</summary>
    public bool Writes => !store.Followed && new EditDesk(store).CanKeep("rules", null);

    public void Open()
    {
        store.Changed += Rebuild;
        store.Received += Hear;
        store.Reopened += Load;
        Rebuild();
        Load();
        int run = ++_run;
        if (!Runs) return;
        _ = Follow(run);
        if (store.Status.IsOpen) _ = ReadFlows();
    }

    public void Close()
    {
        store.Changed -= Rebuild;
        store.Received -= Hear;
        store.Reopened -= Load;
        _run++;
        if (Noting?.Changed != true) Noting = null;
    }

    /// <summary>Hits have no event of their own.</summary>
    private async Task Follow(int run)
    {
        while (run == _run)
        {
            await Task.Delay(3000);
            if (run != _run) return;
            await LoadHits();
        }
    }

    private void Hear(Notice notice)
    {
        if (notice is Notice.RuleSetUpdated or Notice.RuleSetFailed or Notice.ConfigApplied) Load();
        // The answer was about the rules and choices as they were.
        if (notice is Notice.RuleSetUpdated or Notice.ConfigApplied or Notice.SelectorChanged or Notice.GroupSwitched or Notice.ModeChanged && Destination is not null) _ = Ask(again: true);
    }

    private async void Load()
    {
        if (!Runs)
        {
            await Review();
            Raise();
            return;
        }
        var sets = store.Try(Methods.RuleSetList);
        var review = Review();
        await Task.WhenAll(LoadHits(), sets);
        _sets = sets.Result ?? _sets;
        SetsKnown |= sets.Result is not null;
        _loaded = true;
        Raise();
        await review;
        Raise();
    }

    private async Task LoadHits()
    {
        if (await store.Try(Methods.RouteHits) is not { } hits) return;
        _hits = hits;
        // Counts of the rules as they were a moment ago, or will be in one, say nothing of these: each keeps what it had.
        if (_read is not null && _moving is null && hits.Rules.Count == Rules.Count && hits.Rules.All(h => (int)h.Index < Rules.Count && RuleText.Name(Rules[(int)h.Index].Rule) == h.Name))
            (_counts, HitsKnown) = (hits.Rules.ToDictionary(h => Layout.Ids[(int)h.Index]), true);
        Raise();
    }

    /// <summary>Asks what the kernel finds wrong with the rules as they are: ones that never match, for one.</summary>
    private async Task Review()
    {
        if (store.Generation is not { } generation || generation == _planned) return;
        (_planned, _findings) = (generation, null);
        if (await store.Try(Methods.ConfigPlan, new PlanRequest.Patch { PatchValue = "[]", Target = Runs ? null : PlanTarget.Write }) is not { } plan || generation != _planned) return;
        _findings = [.. plan.Findings.Where(f => f.Policy == "route")];
        Mark();
    }

    /// <summary>Puts what was found to the rules it is about, once both are of one generation: it names them by their place, and the list may still be the one before.</summary>
    private void Mark()
    {
        if (_findings is null || _read?.Generation != _planned) return;
        _troubles = _findings.Where(f => f.Rule < (ulong)Layout.Ids.Count).GroupBy(f => Layout.Ids[(int)f.Rule]).ToDictionary(g => g.Key, g => Finding(g.First()));
        _findings = null;
    }

    internal static RuleTrouble Finding(RuleFinding f) => f.Level == FindingLevel.Hint ? new(L.Get("AppliesToIpConnections"), false)
        : new(f.ShadowedBy is { } by ? L.F("ShadowedByRule", by + 1, (f.ShadowedByName is { } name ? L.F("QuotedName", name) : "")) : L.Get("WillNeverMatch"), true);

    private void Rebuild()
    {
        if (store.Config is { } config && !ReferenceEquals(config, _read) && !ReferenceEquals(config, _moving)) Read(config);
        if (!Runs)
        {
            // Nothing keeps these sets up to date yet: they are what the configuration says of them.
            _sets = [.. DeviceShape.List(store.Summary.Config, "rule_sets").Select(Declared)];
            SetsKnown |= store.Config is not null;
            if (store.Generation is { } generation && generation != _planned) Load();
        }
        Raise();
    }

    private void Read(ConfigView config)
    {
        var old = Rules;
        _read = config;
        Rules = RuleOrigin.List(config);
        Layout = new(RuleLayout.Identify(Rules, old, Layout.Ids), config.RuleBlocks ?? [], config.RuleComments ?? [], Layout);
        Mark();
        Settle();
        if (Runs && _hits is not null) _ = LoadHits();
    }

    private static RuleSetStatus Declared(JsonElement set) => new()
    {
        Name = DeviceShape.Text(set, "name") ?? "", Type = WireEnum<RuleSetType>.Parse(DeviceShape.Text(set, "type") ?? RuleSetType.Remote.Name()), Format = DeviceShape.Text(set, "format") ?? "",
        Source = DeviceShape.Text(set, "url") ?? DeviceShape.Text(set, "path") ?? "", Entries = 0,
    };

    /// <summary>The search as a destination to ask about; other text only filters.</summary>
    private string? Destination => Runs ? RuleText.Destination(Search) : null;

    /// <summary>The rules the search leaves; without one what is written around them too, and the default.</summary>
    public IReadOnlyList<RuleRow> Shown => _shown ??= [.. Arranged()];

    private IEnumerable<RuleRow> Arranged()
    {
        RuleRow Row(int i, bool over, bool under)
        {
            var hit = _counts.GetValueOrDefault(Layout.Ids[i]);
            return new(Layout.Key(i)!, Rules[i], i, hit?.Hits ?? (HitsKnown ? 0 : null), hit?.LastHitMs, Answer is { Decided: true } a && a.Rule == i, _troubles.GetValueOrDefault(Layout.Ids[i]))
            {
                Beside = RuleLayout.OneLine(IsFiltered ? Layout.Comment(i) : Layout.Beside(i)), Over = over, Under = under, Parted = !under,
            };
        }
        if (IsFiltered)
        {
            string q = Search.Trim();
            bool Has(string? text) => text?.Contains(q, StringComparison.OrdinalIgnoreCase) == true;
            for (int i = 0; i < Rules.Count; i++)
                if (Has(RuleText.Name(Rules[i].Rule)) || Has(RuleText.Summary(Rules[i].Rule, 1000)) || Has(Target(Rules[i].Rule)) || Has(Layout.Comment(i))) yield return Row(i, false, false);
            yield break;
        }
        List<RuleLayout.Line> lines = [.. Layout.Lines];
        // A comment where nothing is written yet has its line from when it is begun.
        if (Noting is { } note && !lines.Exists(l => l.Seam?.At == note.At)) lines.Insert(lines.FindIndex(l => l.Rule == note.At) is >= 0 and var over ? over : lines.Count, new("seam new", null, new(note.At)));
        bool Written(int n, NoteSide side) => n >= 0 && n < lines.Count && lines[n].Seam is { } seam && ((side == NoteSide.Above ? seam.Above : seam.Below) is not null || Noting is { } now && now.Side == side && now.At == seam.At);
        for (int n = 0; n < lines.Count; n++)
            if (lines[n] is { Rule: { } rule }) yield return Row(rule, Written(n - 1, NoteSide.Above), Written(n + 1, NoteSide.Below));
            else yield return new(lines[n].Key, null, lines[n].Seam!.At) { Seam = lines[n].Seam };
        yield return new("final", null, Rules.Count, _hits?.Final.Hits, _hits?.Final.LastHitMs, Answer is { Decided: true, Rule: null });
    }

    /// <summary>Whether the counts have been read: until then a rule has none, and not zero.</summary>
    public bool HitsKnown { get; private set; }

    public ulong MostHits => Math.Max(1, (_hits?.Rules ?? []).Select(h => h.Hits).Append(_hits?.Final.Hits ?? 0).Max());

    /// <summary>What a rule caught, since when it is counted, and what is wrong with it.</summary>
    public (RuleHit? Hit, RuleTrouble? Trouble) About(RuleOrigin rule) =>
        rule.Index < Layout.Ids.Count && Layout.Ids[rule.Index] is var id ? (_counts.GetValueOrDefault(id), _troubles.GetValueOrDefault(id)) : default;

    public string Final => DeviceShape.Text(store.Summary.Config, "final") ?? "direct";

    /// <summary>`代理 → tokyo-naive`, `直连`, `拦截`.</summary>
    public string Target(JsonElement? rule) => rule is { } r && RuleText.Rejects(r) ? RuleText.Drops(r) ? L.Get("Drop") : Words.Blocked : Way(rule is { } to ? DeviceShape.Text(to, "to") ?? Final : Final);

    /// <summary>A filter is on: the places between the rows are not the places between the rules.</summary>
    public bool IsFiltered => Search.Trim().Length > 0 && Destination is null;

    private string Way(string outbound)
    {
        string label = store.Summary.Label(outbound);
        return store.Selected(outbound) is { } member ? $"{label} → {store.Summary.Label(member)}" : label;
    }

    public bool IsDirect(JsonElement? rule) => !(rule is { } r && RuleText.Rejects(r)) && store.Summary.Find(rule is { } to ? DeviceShape.Text(to, "to") ?? Final : Final)?.Role == Role.Direct;

    /// <summary>Where a rule can send connections: groups, nodes and endpoints, direct.</summary>
    public IReadOnlyList<string> Outbounds => store.Destinations;

    public string OutboundLabel(string name) => store.Summary.Label(name);

    // Asking

    private Task _asking = Task.CompletedTask;
    /// <summary>The name is being looked up.</summary>
    public bool Resolving { get; private set; }

    /// <summary>Asks where the typed destination goes; other text only filters.</summary>
    /// <param name="again">The same is asked once more: the answer there is stands until the new one comes.</param>
    public Task Ask(bool again = false) => _asking = Ask(again, false);

    /// <summary>Looks the name up where that decides. What is only being typed is sent to no DNS server.</summary>
    public async Task Resolve()
    {
        string search = Search;
        await _asking;
        if (search != Search || Resolving || Answer?.Unresolved != true) return;
        Resolving = true;
        Raise();
        await (_asking = Ask(true, true));
    }

    private async Task Ask(bool again, bool resolve)
    {
        Resolving = resolve;
        int asked = ++_asked;
        if (!again) (Answer, Unanswered) = (null, null);
        if (Destination is { } destination)
        {
            try
            {
                var record = await store.Connection.Call(Methods.RouteExplain, new Explain.Destination { DestinationValue = destination, Network = Network.Tcp, Resolve = resolve });
                if (asked != _asked) return;
                (Answer, Unanswered) = (RouteAnswer.Of(record), null);
            }
            catch (Exception e) when (e is RpcException or JsonException or IOException)
            {
                if (asked != _asked) return;
                (Answer, Unanswered) = (null, ReasonText.Of(e));
            }
        }
        Resolving = false;
        Raise();
    }

    public string AnswerRule => Answer?.Rule is { } i && i < Rules.Count ? $"#{i + 1} {RuleText.Title(Rules[i].Rule)}" : L.Get("Default");

    // Changing

    public IEnumerable<string> Names(RuleOrigin? but = null) => Rules.Where(r => r.Index != but?.Index).Select(r => RuleText.Name(r.Rule)).OfType<string>();

    /// <summary>A rule in the list as it is by now, wherever it moved.</summary>
    private static RuleOrigin? Again(IReadOnlyList<RuleOrigin> rules, RuleOrigin rule)
    {
        if (rule.Index < rules.Count && JsonElement.DeepEquals(rules[rule.Index].Rule, rule.Rule)) return rules[rule.Index];
        return rules.Where(r => JsonElement.DeepEquals(r.Rule, rule.Rule)).ToList() is [var one] ? one : null;
    }

    /// <summary>Puts a new rule in front of the one in place `at` now, or last.</summary>
    public Edit Add(int at, JsonElement value, string? comment = null, bool under = false, bool joins = false) => Insert(Rules, at, value, comment, under, joins);

    /// <param name="joins">Where the rule under that place has a comment to itself, it becomes the comment of both.</param>
    internal static Edit Insert(IReadOnlyList<RuleOrigin> now, int at, JsonElement value, string? comment = null, bool under = false, bool joins = false)
    {
        under &= at > 0;
        var beside = under ? now[at - 1] : at < now.Count ? now[at] : null;
        return new(L.F("AddNamedRule", RuleText.Title(value)), view =>
        {
            var rules = RuleOrigin.List(view);
            return beside is null ? RuleChange.Insert(rules, rules.Count, value, comment) : Again(rules, beside) is { } there ? RuleChange.Insert(rules, there.Index + (under ? 1 : 0), value, comment, under, joins && !under ? RuleChange.Alone(view, rules, there.Index) : null) : null;
        }) { OverlayNote = "+ " + RouteNote(value, at) };
    }

    private static string RuleLabel(JsonElement rule, int at) => RuleText.Name(rule) ?? $"#{at + 1}";

    private static string RouteNote(JsonElement rule, int at) =>
        $"{RuleLabel(rule, at)} → {DeviceShape.Text(rule, "to") ?? DeviceShape.Text(rule, "action")}";

    public static Edit Replace(RuleOrigin rule, JsonElement value, string? comment = null) =>
        new(L.F("EditRule", RuleText.Title(value)), view => Again(RuleOrigin.List(view), rule) is { } there ? RuleChange.Replace(there, value, comment) : null)
        { OverlayNote = "~ " + RouteNote(value, rule.Index) };
    public static Edit Remove(RuleOrigin rule) => new(L.F("RemoveRule", RuleText.Title(rule.Rule)), view => Again(RuleOrigin.List(view), rule) is { } there ? RuleChange.Remove(there) : null)
        { OverlayNote = "− " + RuleLabel(rule.Rule, rule.Index) };

    /// <summary>Moves a rule so that it is in that place afterwards.</summary>
    public static Edit Move(RuleOrigin rule, RuleLayout.Place to) => new(L.F("MoveRuleToPosition", RuleText.Title(rule.Rule), to.At + 1), view =>
    {
        var rules = RuleOrigin.List(view);
        return Again(rules, rule) is { } there && to.At < rules.Count ? RuleChange.Move(rules, there, to.At, to.Under, to.Under ? null : RuleChange.Alone(view, rules, to.At, there)) : null;
    }) { OverlayNote = $"#{rule.Index + 1} → #{to.At + 1}" };

    /// <summary>Turns a rule on or off.</summary>
    public static Edit Disable(RuleOrigin rule, bool disabled) => Replace(rule, new RuleDraft(rule.Rule) { Disabled = disabled }.Rule);

    /// <summary>What a condition on a field can name of what there is.</summary>
    public IReadOnlyList<string> Choices(string field) => field switch
    {
        "rule_set" => [.. _sets.Select(s => s.Name)],
        "inbound" => [.. (store.Info?.Listeners ?? []).Select(l => l.Name)],
        "mode" => store.Modes,
        "network" => RuleText.Networks,
        "protocol" => RuleText.Protocols,
        "network_type" => NetworkNames.Types,
        _ => [],
    };

    // Rule sets

    public IReadOnlyList<RuleSetStatus> Sets => [.. _sets.Where(s => Destination is not null || s.Name.Contains(Search.Trim(), StringComparison.OrdinalIgnoreCase))];
    public int SetCount => _sets.Count;
    /// <summary>Whether the kernel, or the configuration, has said which there are.</summary>
    public bool SetsKnown { get; private set; }
    /// <summary>All of them, whatever is searched for.</summary>
    public IReadOnlyList<RuleSetStatus> AllSets => _sets;
    public bool IsUpdating(string set) => _updating.Contains(set);

    /// <summary>How many rules use a set.</summary>
    public int UsesOf(string set) => Rules.Count(r => RuleText.Sets(r.Rule).Contains(set));

    public async Task Update(params string[] names)
    {
        string[] wanted = [.. (names.Length > 0 ? names : [.. _sets.Where(s => s.Type == RuleSetType.Remote).Select(s => s.Name)]).Where(_updating.Add)];
        if (wanted.Length == 0) return;
        Raise();
        await store.Perform(L.Get("RuleSetUpdateFailed"), () => store.Connection.Call(Methods.RuleSetUpdate, new RuleSetUpdate { Names = wanted }, TimeSpan.FromSeconds(90)));
        foreach (string name in wanted) _updating.Remove(name);
        Load();
    }
}
