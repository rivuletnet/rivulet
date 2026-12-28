using System.Globalization;
using Rivulet.Control;

namespace Rivulet;

/// <summary>One of the hosts in trouble.</summary>
/// <param name="Attempts">The connections to it that failed, whatever came between them.</param>
/// <param name="Stage">Where the last of them failed.</param>
/// <param name="Broken">Something had come from it each time.</param>
public sealed record HostTrouble(string Host, int Attempts, string Stage, bool Broken);

/// <summary>How many hosts of something in a list are in trouble, and whether that makes the whole of it fail.</summary>
/// <param name="Words">`3 个域名没连上`.</param>
public sealed record Troubled(int Hosts, string Words, bool Fails);

/// <summary>
/// How the hosts that some connections went to are doing, by the rule the kernel tells at
/// `FlowTiming.FailedStage`: a host tried many times is one, and one that works again none.
/// </summary>
public sealed class HostReach
{
    private sealed class Host
    {
        /// <summary>When the last connection that got through began.</summary>
        public ulong? Through { get; set; }
        public List<(ulong At, string Stage, bool Broken)> Failed { get; } = [];

        /// <summary>Those since then, once they are enough to say it is in trouble.</summary>
        public IReadOnlyList<(ulong At, string Stage, bool Broken)> Trouble
        {
            get
            {
                var since = Failed.Where(f => Through is not { } well || f.At > well).ToList();
                return since.Count > (Through is null ? 0 : 1) ? since : [];
            }
        }
    }

    private readonly Dictionary<string, Host> _hosts = [];
    private readonly HashSet<string> _turnedAway = [];

    public static HostReach Of(IEnumerable<FlowRow> rows, Func<string, bool> isDirect)
    {
        var reach = new HostReach();
        foreach (var row in rows) reach.Add(row, isDirect(row.Flow.Route.Outbound));
        return reach;
    }

    /// <param name="direct">No node carried it.</param>
    private void Add(FlowRow row, bool direct)
    {
        string name = row.Host.ToLowerInvariant();
        Host Known() => _hosts.TryGetValue(name, out var host) ? host : _hosts[name] = new();
        if (row.Blocked) _turnedAway.Add(name);
        else if (row.Outcome == FlowOutcome.Failed) Known().Failed.AddRange((row.Tries.Count > 0 ? row.Tries.Select(t => t.AtMs) : [row.Flow.StartedMs]).Select(at => (at, StageOf(row, direct), row.Flow.Timing?.FailedStage == TimingStage.Transfer)));
        else if (!row.TurnedAway && row.Flow.DownloadedBytes > 0) Known().Through = Math.Max(Known().Through ?? 0, row.Flow.StartedMs);
    }

    /// <summary>The hosts in trouble, those tried most first.</summary>
    public IReadOnlyList<HostTrouble> InTrouble =>
        [.. _hosts.Select(h => (h.Key, h.Value.Failed.Count, h.Value.Trouble)).Where(h => h.Trouble.Count > 0)
            .Select(h => new HostTrouble(h.Key, h.Count, h.Trouble.MaxBy(t => t.At).Stage, h.Trouble.All(t => t.Broken)))
            .OrderByDescending(t => t.Attempts).ThenBy(t => t.Host, StringComparer.Ordinal)];

    /// <summary>The hosts the DNS server blocks.</summary>
    public int Blocked => _turnedAway.Count(h => !_hosts.ContainsKey(h));

    /// <summary>
    /// Whether nothing of what `key` names works: that is what is marked red. For a site, also
    /// when the host a person opens does not. One host alone says nothing of an outbound, and
    /// connections whose app is not known have nothing in common.
    /// </summary>
    public bool Fails(LinkKey key)
    {
        if (key == LinkKey.UnknownProcess) return false;
        bool Bad(string host) => _hosts.TryGetValue(host, out var known) && known.Trouble.Count > 0;
        if (key.Axis == FlowAxis.Site && (Bad(key.Name) || Bad("www." + key.Name))) return true;
        return _hosts.Values.Count(h => h.Trouble.Count > 0) >= (key.Axis == FlowAxis.Exit ? 2 : 1) && _hosts.Values.All(h => h.Through is null);
    }

    /// <summary>What a list says of it; null when all of its hosts were reached.</summary>
    public Troubled? Said(LinkKey key) => InTrouble is { Count: > 0 } hosts ? new(hosts.Count, Words(hosts), Fails(key)) : null;

    private static string Words(IReadOnlyList<HostTrouble> hosts) => Rivulet.Words.Text(TextTable.Word, hosts.All(h => h.Broken) ? "hosts.broken" : "hosts.unreached",
        new Dictionary<string, string> { ["count"] = hosts.Count.ToString(CultureInfo.InvariantCulture) });

    private static string StageOf(FlowRow row, bool direct) => row.Flow.Timing?.FailedStage switch
    {
        TimingStage.Resolve => Rivulet.Words.Stage(InsightStage.Resolve),
        TimingStage.Connect => ProblemWords.Leg(direct ? InsightLeg.Site : InsightLeg.Node),
        TimingStage.Tls => ProblemWords.Leg(InsightLeg.Node),
        TimingStage.Confirm => ProblemWords.Leg(InsightLeg.Site),
        _ => Rivulet.Words.Text(TextTable.Stage, TimingStage.Transfer.Name()),
    };
}
