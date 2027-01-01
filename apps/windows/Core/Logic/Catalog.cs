using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// Node, group and endpoint types as the kernel's configuration schema describes them. The
/// app has no code of its own per protocol; a type the kernel adds shows up here.
/// </summary>
public sealed class Catalog
{
    /// <param name="TlsTitle">The display name over TLS, like `HTTPS`.</param>
    /// <param name="Server">The field holding a node's `host:port`.</param>
    /// <param name="Section">The part of the configuration holding components of the type.</param>
    /// <param name="Primary">The fields a form shows first, the required ones among them.</param>
    /// <param name="More">Every other field but `type` and `name`.</param>
    public sealed record TypeSpec(string Type, string Title, Role Role, string? TlsTitle, string? Server, string Section, IReadOnlyList<Field> Primary, IReadOnlyList<Field> More)
    {
        public IEnumerable<Field> Fields => Primary.Concat(More);
    }

    /// <param name="Secret">A password or key.</param>
    /// <param name="Reference">Names a node, group or endpoint.</param>
    /// <param name="Schema">The field's own schema, references followed.</param>
    public sealed record Field(string Name, string Title, string Description, bool Required, bool Secret, bool Reference, JsonElement Schema);

    /// <summary>Knows no types, until the schema arrives.</summary>
    public static readonly Catalog Empty = new(default);

    private readonly JsonElement _root;
    private readonly Dictionary<string, TypeSpec> _types = [];

    public bool IsEmpty => _types.Count == 0;

    private static readonly Lazy<JsonElement> Translations = new(() =>
    {
        using var stream = typeof(Catalog).Assembly.GetManifestResourceStream("schema-text.json");
        return stream is null ? default : JsonSerializer.Deserialize<JsonElement>(stream);
    });

    private static string Caption(string source) => L.Language == "zh" ? source
        : DeviceShape.Text(DeviceShape.Get(Translations.Value, source), L.Language) ?? source;

    private static string? Caption(JsonElement schema, string field) =>
        DeviceShape.Text(schema, field) is { } source ? Caption(source) : null;

    public Catalog(JsonElement schema)
    {
        _root = schema;
        foreach (var (kind, fallback) in new[] { ("node", Role.Node), ("group", Role.Group), ("endpoint", Role.Endpoint) })
            foreach (var branch in DeviceShape.List(DeviceShape.Get(DeviceShape.Get(schema, "$defs"), kind), "oneOf"))
            {
                var b = Resolve(branch);
                var properties = DeviceShape.Get(b, "properties");
                if (DeviceShape.Get(properties, "type") is not { } t || DeviceShape.Text(Resolve(t), "const") is not { } type || _types.ContainsKey(type)) continue;
                var role = DeviceShape.Text(b, "x-rivulet-role") is { } r && Enum.TryParse<Role>(r, ignoreCase: true, out var known) ? known : fallback;
                var fields = Fields(b).Where(f => f.Name is not ("type" or "name")).ToList();
                var first = DeviceShape.List(b, "x-rivulet-primary").Select(n => fields.Find(f => f.Name == n.GetString())).OfType<Field>().ToList();
                first.AddRange(fields.Where(f => f.Required && !first.Contains(f)));
                _types[type] = new(type, Caption(b, "title") is { Length: > 0 } title ? title : type, role, DeviceShape.Text(b, "x-rivulet-tls-title"),
                    DeviceShape.Text(b, "x-rivulet-server") is { } field && DeviceShape.Get(properties, field) is not null ? field : null, kind + "s", first, [.. fields.Except(first)]);
            }
    }

    public TypeSpec? Spec(string type) => _types.GetValueOrDefault(type);
    /// <summary>The types of a role, in the schema's order.</summary>
    public IEnumerable<TypeSpec> OfRole(Role role) => _types.Values.Where(t => t.Role == role);

    /// <summary>The fields of an object's schema; one that allows a single value is left out, there being nothing to choose.</summary>
    public IReadOnlyList<Field> Fields(JsonElement? schema)
    {
        if (schema is not { ValueKind: JsonValueKind.Object } s || DeviceShape.Get(s = Resolve(s), "properties") is not { } properties) return [];
        var required = DeviceShape.List(s, "required").Select(r => r.GetString()).ToHashSet();
        var found = new List<Field>();
        foreach (var p in properties.EnumerateObject().OrderBy(p => p.Name, StringComparer.Ordinal))
        {
            var own = Resolve(p.Value);
            if (p.Name != "type" && (DeviceShape.Get(own, "const") is not null || DeviceShape.List(own, "enum").Count() == 1)) continue;
            found.Add(new(p.Name, Caption(own, "title") ?? p.Name, Caption(own, "description") ?? "", required.Contains(p.Name),
                DeviceShape.Get(own, "x-rivulet-secret") is { ValueKind: JsonValueKind.True }, DeviceShape.Text(own, "x-rivulet-reference") == "outbound", own));
        }
        return found;
    }

    /// <summary>The fields of nested settings (`tls`, `multiplex`), the primary ones first; none for other fields.</summary>
    public IReadOnlyList<Field> Nested(Field field)
    {
        var first = DeviceShape.List(field.Schema, "x-rivulet-primary").Select(n => n.GetString()).ToList();
        return [.. Fields(field.Schema).OrderBy(f => first.IndexOf(f.Name) is >= 0 and var i ? i : first.Count)];
    }

    /// <summary>What an endpoint is set to on this device, whatever its type.</summary>
    public IReadOnlyList<Field> DeviceFields =>
        Fields(DeviceShape.Get(DeviceShape.Get(DeviceShape.Get(DeviceShape.Get(DeviceShape.Get(_root, "$defs"), "device"), "properties"), "endpoints"), "additionalProperties"));

    /// <summary>The fields of an endpoint type kept on this device, the peers' keys aside.</summary>
    public IReadOnlyList<Field> DeviceFieldsOf(string type) =>
        [.. DeviceFields.Where(f => f.Name != "peers" && DeviceShape.List(f.Schema, "x-rivulet-types").Any(t => t.GetString() == type))];

    /// <summary>How a form edits a field.</summary>
    public enum InputKind { Text, Secret, Number, Toggle, Choice, Reference, List, Numbers, Nested, Json }

    public (InputKind Kind, IReadOnlyList<(JsonElement Value, string Title)> Choices) Input(Field field)
    {
        if (Nested(field).Count > 0) return (InputKind.Nested, []);
        var types = new HashSet<string>();
        var choices = new List<(JsonElement, string)>();
        bool texts = false, numbers = false;
        void Visit(JsonElement schema, int depth)
        {
            if (schema.ValueKind != JsonValueKind.Object || depth > 4) return;
            var s = Resolve(schema);
            if (DeviceShape.Text(s, "type") is { } one) types.Add(one);
            foreach (var t in DeviceShape.List(s, "type")) types.Add(t.GetString()!);
            if (DeviceShape.Get(s, "const") is { } only) choices.Add((only, RuleText.Plain(only)));
            var titles = DeviceShape.List(s, "x-rivulet-enum-titles").Select(RuleText.Plain).ToList();
            choices.AddRange(DeviceShape.List(s, "enum").Select((v, i) => (v, i < titles.Count ? Caption(titles[i]) : FieldText.Of(v))));
            if (DeviceShape.Text(s, "type") == "array" && DeviceShape.Get(s, "items") is { } items)
            {
                items = Resolve(items);
                texts |= DeviceShape.Text(items, "type") == "string" || DeviceShape.Get(items, "enum") is not null;
                numbers |= DeviceShape.Text(items, "type") == "integer";
            }
            foreach (string k in new[] { "anyOf", "oneOf" }) foreach (var branch in DeviceShape.List(s, k)) Visit(branch, depth + 1);
        }
        Visit(field.Schema, 0);
        // To say nothing is to leave the field out, which every form offers itself.
        choices.RemoveAll(c => c.Item1.ValueKind == JsonValueKind.Null);
        var kind = choices.Count > 0 && !types.Contains("array") ? InputKind.Choice
            : types.Contains("boolean") ? InputKind.Toggle
            : types.Contains("array") && texts ? InputKind.List
            : types.Contains("array") && numbers && !types.Contains("object") ? InputKind.Numbers
            : types.Contains("object") || types.Contains("array") ? InputKind.Json
            : types.Contains("integer") || types.Contains("number") ? InputKind.Number
            : !types.Contains("string") ? InputKind.Json
            : field.Secret ? InputKind.Secret : field.Reference ? InputKind.Reference : InputKind.Text;
        return (kind, choices);
    }

    public static JsonElement? Default(Field field) => DeviceShape.Get(field.Schema, "default");

    /// <summary>The schema's default as an empty field shows it: `默认 1280`.</summary>
    public string? DefaultText(Field field)
    {
        if (Default(field) is not { } value || value.ValueKind == JsonValueKind.Object) return null;
        string title = Input(field).Choices.FirstOrDefault(c => JsonElement.DeepEquals(c.Value, value)).Title ?? FieldText.Of(value);
        return L.Get("DefaultPrefix") + title;
    }

    /// <summary>Follows `$ref` to the definition it names, the keywords beside it winning.</summary>
    private JsonElement Resolve(JsonElement s)
    {
        for (int i = 0; i < 16 && DeviceShape.Text(s, "$ref") is { } reference && reference.StartsWith("#/", StringComparison.Ordinal); i++)
        {
            JsonElement? target = _root;
            foreach (string part in reference[2..].Split('/')) target = DeviceShape.Get(target, part);
            var own = s.EnumerateObject().Where(p => p.Name != "$ref").ToDictionary(p => p.Name, p => p.Value);
            if (target is not { ValueKind: JsonValueKind.Object } found) return s;
            foreach (var p in found.EnumerateObject()) own.TryAdd(p.Name, p.Value);
            s = Wire.Write(own);
        }
        return s;
    }

    /// <summary>A type the schema does not know is treated as a node.</summary>
    public Role RoleOf(string type) => _types.GetValueOrDefault(type)?.Role ?? Role.Node;

    public string Label(string type) => _types.GetValueOrDefault(type)?.Title ?? type;

    /// <summary>A component's display name: its type's, or the one over TLS when it has TLS on.</summary>
    public string Label(Component c) => _types.GetValueOrDefault(c.Type) is not { } spec ? c.Type
        : spec.TlsTitle is { } tls && DeviceShape.Get(DeviceShape.Get(c.Value, "tls"), "enabled") is { ValueKind: JsonValueKind.True } ? tls : spec.Title;

    /// <summary>A node's `server` as written.</summary>
    public string? Address(Component c) => _types.GetValueOrDefault(c.Type)?.Server is { } field ? DeviceShape.Text(c.Value, field) : null;
}

/// <summary>A node, group or endpoint as configured, or a built-in one.</summary>
public sealed record Component(string Name, string Type, Role Role, JsonElement Value, bool Builtin = false);

/// <summary>What the pages keep of the configuration: names, types and roles, in order.</summary>
public sealed class ConfigSummary
{
    public static readonly ConfigSummary Empty = new(default, Catalog.Empty);

    private readonly Dictionary<string, Component> _byName = [];
    private readonly SortedSet<string> _modes = new(StringComparer.Ordinal);

    public JsonElement Config { get; }
    /// <summary>Nodes, groups, then endpoints, in configuration order; then the built-in ones not declared.</summary>
    public IReadOnlyList<Component> Components { get; }
    public IReadOnlyDictionary<string, Role> Roles { get; }
    /// <summary>Node sources, in configuration order.</summary>
    public IReadOnlyList<string> Subscriptions { get; }

    public ConfigSummary(JsonElement config, Catalog catalog)
    {
        Config = config;
        foreach (var (section, kind) in new[] { ("nodes", Role.Node), ("groups", Role.Group), ("endpoints", Role.Endpoint) })
            foreach (var o in DeviceShape.List(config, section))
                // A group may leave out its type: it is then a manual selector.
                if (DeviceShape.Text(o, "name") is { } name && (DeviceShape.Text(o, "type") ?? (kind == Role.Group ? "selector" : null)) is { } type)
                    _byName.TryAdd(name, new(name, type, kind == Role.Node ? catalog.RoleOf(type) : kind, o));
        foreach (var (name, role) in new[] { ("direct", Role.Direct), ("block", Role.Block) })
            _byName.TryAdd(name, new(name, name, role, default, Builtin: true));
        Components = [.. _byName.Values];
        Roles = Components.ToDictionary(c => c.Name, c => c.Role);
        Subscriptions = [.. DeviceShape.List(config, "subscriptions").Select(s => DeviceShape.Text(s, "name")).OfType<string>()];
        foreach (var rule in Rules) Visit(rule);
    }

    public IEnumerable<JsonElement> Rules => DeviceShape.List(Config, "rules");
    public Component? Find(string name) => _byName.GetValueOrDefault(name);
    /// <summary>What a node, group or endpoint is called wherever it shows.</summary>
    public string Label(string name) => Nodes.Label(name, Find(name)?.Role);
    /// <summary>What something may leave through, with what each is called.</summary>
    public IReadOnlyList<(string Name, string Label)> Ways(IEnumerable<string> except) =>
        [.. Components.Where(c => c.Role != Role.Block && !except.Contains(c.Name)).Select(c => (c.Name, Label(c.Name)))];

    private void Visit(JsonElement c)
    {
        if (DeviceShape.Text(c, "mode") is { } one) _modes.Add(one);
        foreach (var m in DeviceShape.List(c, "mode")) if (m.ValueKind == JsonValueKind.String) _modes.Add(m.GetString()!);
        foreach (string key in new[] { "any", "all" }) foreach (var sub in DeviceShape.List(c, key)) Visit(sub);
        if (DeviceShape.Get(c, "not") is { } not) Visit(not);
    }

    /// <summary>
    /// The modes to offer: always `rule`, which rules rarely name, then `global` and
    /// `direct` when known, then the rest by name; the current one is always included.
    /// </summary>
    public IReadOnlyList<string> Modes(string? current)
    {
        var found = new SortedSet<string>(_modes, StringComparer.Ordinal) { "rule" };
        if (current is not null) found.Add(current);
        string[] preferred = ["rule", "global", "direct"];
        return [.. preferred.Where(found.Contains), .. found.Except(preferred)];
    }
}
