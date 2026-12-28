using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// The rules as they were when a connection was made. A record names the rule it went by with a
/// number, and that number is another rule's once the rules change.
/// </summary>
public sealed class PastRules
{
    /// <summary>The most configurations it keeps the rules of.</summary>
    private const int Most = 16;

    private readonly KernelStore _store;
    /// <summary>By their generation; null while they are asked for, and for one the kernel no longer has.</summary>
    private readonly Dictionary<ulong, IReadOnlyList<JsonElement>?> _known = [];

    /// <summary>The rules of one that was asked for are here.</summary>
    public event Action? Changed;

    public PastRules(KernelStore store)
    {
        _store = store;
        // Perhaps another kernel, which counts anew.
        store.Reopened += _known.Clear;
    }

    /// <summary>What the rule asked for that a connection went by: `域名后缀 example.com`. Null for one that has a name, and while or where the rules of then are not known; it never says what stands there now.</summary>
    public string? Condition(FlowRow row)
    {
        string reason = row.Flow.Rejection?.Reason ?? row.Flow.Route.Reason;
        if (Flows.RuleIndex(reason) is not { } index || Flows.Named(reason)) return null;
        return Of(row.Flow.Generation) is { } rules && index < rules.Count ? RuleText.Summary(rules[index]) : null;
    }

    private IReadOnlyList<JsonElement>? Of(ulong generation)
    {
        if (_store.Config is { } now && now.Generation == generation) return Rules(now);
        if (_known.TryGetValue(generation, out var rules)) return rules;
        if (_known.Count >= Most) _known.Clear();
        _known[generation] = null;
        Ask(generation);
        return null;
    }

    private async void Ask(ulong generation)
    {
        if (await _store.Try(Methods.ConfigGet, generation) is not { } view || !_known.ContainsKey(generation)) return;
        _known[generation] = Rules(view);
        Changed?.Invoke();
    }

    private static List<JsonElement> Rules(ConfigView view) => [.. DeviceShape.List(view.Config, "rules")];
}
