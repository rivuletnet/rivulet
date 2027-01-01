using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>Changes to the rules as the kernel's patch operations.</summary>
public static class RuleChange
{
    private static JsonObject Op(string op, params (string Name, JsonNode? Value)[] fields)
    {
        var o = new JsonObject { ["op"] = op, ["section"] = "rules" };
        foreach (var (name, value) in fields) if (value is not null) o[name] = value;
        return o;
    }

    private static JsonNode Node(JsonElement value) => JsonNode.Parse(value.GetRawText())!;

    /// <param name="comment">What is written of the rule alone, which only the file has. Null leaves it, an empty one takes it away.</param>
    public static ConfigPatch Replace(RuleOrigin at, JsonElement value, string? comment = null) =>
        new([Op("replace_rule", ("rule", at.Index), ("value", Node(value)))], at.FileIndex is { } f ? [Op("replace_rule", ("rule", f), ("value", Node(value)), ("comment", comment))] : null);

    public static ConfigPatch Remove(RuleOrigin at) => new([Op("remove_rule", ("rule", at.Index))], at.FileIndex is { } f ? [Op("remove_rule", ("rule", f))] : null);

    /// <summary>The rule of the file to name a place by: after the one above it, or before the one under it.</summary>
    private static (string Side, int Index)? Beside(IReadOnlyList<RuleOrigin> rules, int at, bool under)
    {
        if (under && rules.Take(at).LastOrDefault(r => r.FileIndex is not null)?.FileIndex is { } above) return ("after", above);
        return rules.Skip(at).FirstOrDefault(r => r.FileIndex is not null)?.FileIndex is { } below ? ("before", below) : null;
    }

    /// <summary>
    /// Puts a rule into the file at a place. In front of one that stands alone under a comment
    /// the kernel puts it over that comment, which is that rule's own: `before` does not say which
    /// side of it is meant. For the two to stand under it together the new one goes after the
    /// other, and that one after it.
    /// </summary>
    private static IEnumerable<JsonObject> Put(JsonElement value, (string Side, int Index)? place, RuleOrigin? alone, string? comment = null)
    {
        if (alone is null || place is not ("before", var at))
            return [Op("insert_rule", ("value", Node(value)), (place?.Side ?? "before", place?.Index), ("comment", comment))];
        return
        [
            Op("insert_rule", ("value", Node(value)), ("after", at), ("comment", comment)),
            Op("remove_rule", ("rule", at)),
            Op("insert_rule", ("value", Node(alone.Rule)), ("after", at)),
        ];
    }

    /// <summary>Puts a rule in front of the one in place `at`, or last when there is none.</summary>
    /// <param name="under">With the rules above that place, not with those under it.</param>
    /// <param name="alone">The rule under that place, when the new one is to stand with it under the comment it has to itself now.</param>
    public static ConfigPatch Insert(IReadOnlyList<RuleOrigin> rules, int at, JsonElement value, string? comment = null, bool under = false, RuleOrigin? alone = null) =>
        new([Op("insert_rule", ("value", Node(value)), ("before", at < rules.Count ? at : null))], [.. Put(value, Beside(rules, at, under), alone, comment is { Length: > 0 } ? comment : null)]);

    /// <summary>Moves a rule so that it is in place `to` afterwards.</summary>
    /// <param name="under">With the rules above that place, not with those under it.</param>
    /// <param name="alone">As for <see cref="Insert"/>.</param>
    public static ConfigPatch Move(IReadOnlyList<RuleOrigin> rules, RuleOrigin rule, int to, bool under = false, RuleOrigin? alone = null)
    {
        var rest = rules.Where(r => r.Index != rule.Index).ToList();
        return new([Op("remove_rule", ("rule", rule.Index)), Op("insert_rule", ("value", Node(rule.Rule)), ("before", to < rest.Count ? to : null))],
            rule.FileIndex is not { } f ? null : [Op("remove_rule", ("rule", f)), .. Put(rule.Rule, Beside(rest, to, under) is var (side, i) ? (side, i > f ? i - 1 : i) : null, alone)]);
    }

    /// <summary>
    /// The rule a place is in front of, when no other stands with it under the comment there. One
    /// that is moved from below it does: the kernel keeps the comment over the two.
    /// </summary>
    /// <param name="at">The place, among the rules without `but`.</param>
    public static RuleOrigin? Alone(ConfigView view, IReadOnlyList<RuleOrigin> rules, int at, RuleOrigin? but = null)
    {
        if (rules.Where(r => r.Index != but?.Index).Skip(at).FirstOrDefault(r => r.FileIndex is not null) is not { } next) return null;
        var blocks = view.RuleBlocks ?? [];
        int n = blocks.Count(b => b.First <= (ulong)next.Index) - 1;
        if (n < 0 || blocks[n].Above is null) return null;
        int last = n + 1 < blocks.Count ? (int)blocks[n + 1].First : rules.Count;
        return rules.Take(last).Skip((int)blocks[n].First).Any(r => r.FileIndex is not null && r != next) ? null : next;
    }

    /// <summary>The comment above or below rules of the file that stand together; none when it is empty.</summary>
    /// <param name="parts">They stand together, apart from the others, only from then on.</param>
    public static ConfigPatch Note(string text, NoteSide side, int first, int last, bool parts) =>
        new([], [Op("set_rule_block", ("first", first), (side == NoteSide.Above ? "above" : "below", text), ("last", parts ? last : null))]);
}

/// <summary>A rule as the editor has it: conditions row by row, then where it goes.</summary>
public sealed class RuleDraft
{
    public sealed class Row
    {
        public bool Negate { get; set; }
        public string Field { get; set; } = "domain_suffix";
        /// <summary>The values as typed, apart by commas or spaces; paths line by line.</summary>
        public string Text { get; set; } = "";

        public IReadOnlyList<string> Values => RuleText.Domains(Field, Text).Split(RuleText.ByLine(Field) ? ['\n', '\r'] : [',', '，', ' ', '、', '\n', '\r'],
            StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);

        public static string Join(string field, IEnumerable<string> values) => string.Join(RuleText.ByLine(field) ? "\n" : ", ", values);

        /// <summary>Adds a value after the ones it has, or takes it out.</summary>
        public void Put(string value, bool on = true)
        {
            if (on != Values.Contains(value)) Text = Join(Field, on ? Values.Append(value) : Values.Where(v => v != value));
        }

        private static bool Chosen(string field) => RuleText.Find(field)?.Kind is RuleText.Kind.Bool or RuleText.Kind.NetworkType;

        /// <summary>About another field, with what was typed where that can be a value of it.</summary>
        /// <param name="network">The kind of the network there is now.</param>
        public void Become(string field, string? network)
        {
            string was = Field;
            Field = field;
            if (RuleText.Find(field)?.Kind == RuleText.Kind.Bool) Text = "true";
            else if (RuleText.Find(field)?.Kind == RuleText.Kind.NetworkType) Text = network is not null && NetworkNames.Types.Contains(network) ? network : NetworkNames.Types[0];
            else if (Chosen(was) || Listed(was) != Listed(field)) Text = "";
        }

        /// <summary>Whether a field's values are ones there are, and not typed.</summary>
        private static bool Listed(string field) => field is "protocol" or "network" or "rule_set" or "inbound" or "mode";

        internal bool Same(Row other) => Negate == other.Negate && Field == other.Field && Text == other.Text;
        internal Row Copy() => new() { Negate = Negate, Field = Field, Text = Text };
    }

    private readonly JsonElement? _base;
    private readonly List<string> _extra = [];
    // As the draft would write the rule before anything is changed: what still is like that stays
    // as it is written, or the kernel would take it for another rule and count anew.
    private readonly JsonObject _rewritten = [];

    public string Name { get; set; } = "";
    public List<Row> Rows { get; } = [];
    /// <summary>Any one of the rows is enough, not all of them.</summary>
    public bool Either { get; set; }
    public bool Reject { get; set; }
    public bool Drop { get; set; }
    public string Outbound { get; set; } = "";
    public bool Disabled { get; set; }
    /// <summary>Resolves a domain first, so conditions on addresses can judge it.</summary>
    public bool Resolve { get; set; }
    /// <summary>What is written of it in the file.</summary>
    public string Comment { get; set; } = "";
    /// <summary>How long a temporary rule is to stay from now on; null for as long as it does anyway.</summary>
    public Life? Lasts { get; set; }
    /// <summary>Conditions the rows have no place for; they stay as they are.</summary>
    public IReadOnlyList<string> Extra => _extra;

    public RuleDraft() => Rows.Add(new());

    public RuleDraft(JsonElement rule)
    {
        _base = rule;
        var any = RuleText.Alternatives(rule);
        Either = any is not null;
        var conditions = any ?? RuleText.Together(rule);
        if (conditions is null) (conditions, _extra) = RuleText.Conditions(rule);
        Rows.AddRange(conditions.Select(c => new Row { Negate = c.Negate, Field = c.Field, Text = Row.Join(c.Field, c.Values) }));
        Name = RuleText.Name(rule) ?? "";
        Reject = RuleText.Rejects(rule);
        Drop = RuleText.Drops(rule);
        Outbound = DeviceShape.Text(rule, "to") ?? "";
        Disabled = RuleText.Disabled(rule);
        Resolve = DeviceShape.Get(rule, "resolve") is { ValueKind: JsonValueKind.True };
        _rewritten = Written;
    }

    private RuleDraft(RuleDraft of)
    {
        (_base, _extra, _rewritten) = (of._base, of._extra, of._rewritten);
        (Name, Either, Reject, Drop, Outbound, Disabled, Resolve, Comment, Lasts) = (of.Name, of.Either, of.Reject, of.Drop, of.Outbound, of.Disabled, of.Resolve, of.Comment, of.Lasts);
        Rows.AddRange(of.Rows.Select(r => r.Copy()));
    }

    public RuleDraft Copy() => new(this);

    /// <summary>What was changed here, of the rule as it is by now.</summary>
    /// <param name="original">What this was before.</param>
    /// <param name="now">What that has become.</param>
    public RuleDraft Onto(RuleDraft original, RuleDraft now)
    {
        T Of<T>(Func<RuleDraft, T> part) => EqualityComparer<T>.Default.Equals(part(this), part(original)) ? part(now) : part(this);
        var draft = now.Copy();
        (draft.Name, draft.Either, draft.Reject, draft.Drop, draft.Outbound) = (Of(d => d.Name), Of(d => d.Either), Of(d => d.Reject), Of(d => d.Drop), Of(d => d.Outbound));
        (draft.Disabled, draft.Resolve, draft.Comment, draft.Lasts) = (Of(d => d.Disabled), Of(d => d.Resolve), Of(d => d.Comment), Of(d => d.Lasts));
        if (Rows.Count == original.Rows.Count && Rows.Zip(original.Rows).All(p => p.First.Same(p.Second))) return draft;
        draft.Rows.Clear();
        draft.Rows.AddRange(Rows.Select(r => r.Copy()));
        return draft;
    }

    /// <summary>The same without the conditions that have no value.</summary>
    public RuleDraft Filled()
    {
        var filled = Copy();
        filled.Rows.RemoveAll(r => r.Values.Count == 0);
        return filled;
    }

    /// <summary>Whether both say the same, unfinished rows included.</summary>
    public bool Same(RuleDraft other) =>
        (Name.Trim(), Either && Rows.Count > 1, Reject, Reject && Drop, Reject ? "" : Outbound, Disabled, Resolve, Trimmed(Comment), Lasts)
            == (other.Name.Trim(), other.Either && other.Rows.Count > 1, other.Reject, other.Reject && other.Drop, other.Reject ? "" : other.Outbound, other.Disabled, other.Resolve, Trimmed(other.Comment), other.Lasts)
        && Rows.Count == other.Rows.Count && Rows.Zip(other.Rows).All(p => p.First.Same(p.Second));

    private static string Trimmed(string comment) => comment.ReplaceLineEndings("\n").Trim();

    /// <summary>The comment as it is written, null when it is the one there was.</summary>
    public string? CommentAfter(RuleDraft original) => Trimmed(Comment) is var now && now == Trimmed(original.Comment) ? null : now;

    private static JsonNode? Value(Row row)
    {
        static JsonNode? List(IEnumerable<JsonNode> values) => values.ToArray() is { Length: > 0 } all ? new JsonArray(all) : null;
        return RuleText.Find(row.Field)?.Kind switch
        {
            RuleText.Kind.Bool => row.Values.FirstOrDefault() != "false",
            RuleText.Kind.Port => List(row.Values.Select(v => ushort.TryParse(v, out ushort p) ? (JsonNode?)(int)p : null).OfType<JsonNode>()),
            RuleText.Kind.Network => List(row.Values.Select(v => (JsonNode)v.ToLowerInvariant())),
            _ => List(row.Values.Select(v => (JsonNode)v)),
        };
    }

    /// <summary>
    /// The rule written anew. Rows without values are left out, rows of one field are one
    /// condition, and what the editor does not show stays as it was.
    /// </summary>
    private JsonObject Written
    {
        get
        {
            var o = new JsonObject();
            if (Name.Trim() is { Length: > 0 } name) o["name"] = name;
            if (Disabled) o["disabled"] = true;
            var rows = Rows.Select(r => (r.Negate, r.Field, Value: Value(r))).Where(r => r.Value is not null).ToList();
            if (Either && rows.Count > 1)
                o["any"] = new JsonArray([.. rows.Select(r => (JsonNode)(r.Negate ? new JsonObject { ["not"] = new JsonObject { [r.Field] = r.Value } } : new JsonObject { [r.Field] = r.Value }))]);
            else
            {
                foreach (var group in rows.Where(r => !r.Negate).GroupBy(r => r.Field))
                    o[group.Key] = group.Count() == 1 ? group.First().Value : new JsonArray([.. group.SelectMany(r => r.Value is JsonArray many ? many.Select(v => v!.DeepClone()) : [r.Value!])]);
                var not = rows.Where(r => r.Negate).Select(r => (JsonNode)new JsonObject { [r.Field] = r.Value }).ToArray();
                if (not.Length > 0) o["not"] = not.Length == 1 ? not[0] : new JsonObject { ["any"] = new JsonArray(not) };
            }
            foreach (string kept in _extra) if (!o.ContainsKey(kept) && DeviceShape.Get(_base, kept) is { } v) o[kept] = JsonNode.Parse(v.GetRawText());
            if (Resolve) o["resolve"] = true;
            if (Reject)
            {
                o["action"] = "reject";
                if (Drop) o["method"] = "drop";
            }
            else o["to"] = Outbound;
            return o;
        }
    }

    /// <summary>The rule as configuration: what is not changed as it was written, in its place, and the rest after it.</summary>
    public JsonElement Rule
    {
        get
        {
            var now = Written;
            if (_base is not { ValueKind: JsonValueKind.Object } given) return JsonSerializer.SerializeToElement(now);
            bool Same(string key) => JsonNode.DeepEquals(now[key], _rewritten[key]);
            // Where the conditions are listed they are kept or written anew as a whole.
            bool listed = _extra.Count == 0 && given.EnumerateObject().Any(p => p.Name is "any" or "all");
            var written = now.Select(p => p.Key).Union(_rewritten.Select(p => p.Key)).Where(k => !RuleText.IsOther(k)).ToList();
            bool whole = listed && written.TrueForAll(Same);
            var o = new JsonObject();
            foreach (var p in given.EnumerateObject())
            {
                if (whole && !RuleText.IsOther(p.Name)) o[p.Name] = JsonNode.Parse(p.Value.GetRawText());
                else if ((!listed || RuleText.IsOther(p.Name)) && Same(p.Name)) o[p.Name] = JsonNode.Parse(p.Value.GetRawText());
                else if (now[p.Name] is { } changed) o[p.Name] = changed.DeepClone();
            }
            foreach (var (key, value) in now) if (!o.ContainsKey(key) && !(whole && written.Contains(key))) o[key] = value?.DeepClone();
            // How to refuse is nothing to a rule that does not.
            if (!Reject) o.Remove("method");
            return JsonSerializer.SerializeToElement(o);
        }
    }

    /// <summary>What keeps this from being a rule, in words.</summary>
    public string? Problem(IEnumerable<string> names)
    {
        // Left in, it would say nothing, and a rule without conditions takes every connection.
        if (Rows.Exists(r => r.Values.Count == 0 && RuleText.Find(r.Field)?.Kind != RuleText.Kind.Bool)) return L.Get("SomeConditionsAreIncomplete");
        if (Rows.Find(r => RuleText.Find(r.Field)?.Kind == RuleText.Kind.Port && !r.Values.All(v => ushort.TryParse(v, out _))) is not null) return L.Get("InvalidPort");
        if (!Reject && Outbound.Length == 0) return L.Get("RouteNotSet");
        return Name.Trim() is { Length: > 0 } name && names.Contains(name) ? L.F("AlreadyExists", name) : null;
    }
}
