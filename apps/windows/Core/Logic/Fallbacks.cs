namespace Rivulet;

/// <summary>One of the tries of a row that stands for several.</summary>
/// <param name="Port">The app's own; the same again is the same packet sent again.</param>
public sealed record FlowTry(ulong Id, ulong AtMs, string Port);

/// <summary>
/// An app whose QUIC was refused for it to go on over TCP tries again, for the same name and
/// for others, and none of the tries is a connection to anyone but the kernel. One that cannot
/// get through tries again as well. The tries of one app for one name are one connection to
/// the reader, listed where the first one was. The cases every client keeps to are in
/// `apps/cases/fallbacks.json`.
/// </summary>
public sealed partial record FlowRow
{
    /// <summary>The tries it stands for, from the first to the last; none when it is only itself.</summary>
    public IReadOnlyList<FlowTry> Tries { get; init; } = [];

    /// <summary>`×7`; null when it is only itself.</summary>
    public string? Times => Tries.Count > 1 ? $"×{Tries.Count}" : null;

    /// <summary>What tells the tries of one kind from those of another; null for one that is no such try.</summary>
    internal string? Repeated => Outcome switch
    {
        FlowOutcome.FellBack => "", FlowOutcome.Failed => $"{Flow.End?.Code}/{Flow.Timing?.FailedStage}", _ => null,
    };

    /// <summary>The rows with the tries of one app for one name that came to the same in one row.</summary>
    public static IReadOnlyList<FlowRow> Joined(IReadOnlyCollection<FlowRow> rows)
    {
        var tries = rows.Where(r => r.Repeated is not null).OrderBy(r => r.Flow.StartedMs).ThenBy(r => r.Id).ToList();
        if (tries.Count < 2) return [.. rows];
        var runs = new List<Run>();
        var byName = new Dictionary<(string, string, string?), List<Run>>();
        foreach (var row in tries)
        {
            var name = (row.Host.ToLowerInvariant(), Split(row.Flow.Destination).Port, row.Repeated);
            if (!byName.TryGetValue(name, out var those)) byName[name] = those = [];
            // The latest one it can be of.
            if (those.FindLast(r => r.Takes(row)) is { } run) run.Add(row);
            else
            {
                run = new(row);
                those.Add(run);
                runs.Add(run);
            }
        }
        var joined = runs.ToDictionary(r => r.Key, r => r.Row);
        return [.. rows.Where(r => r.Repeated is null || joined.ContainsKey(r.Key)).Select(r => r.Repeated is null ? r : joined[r.Key])];
    }

    private sealed class Run(FlowRow first)
    {
        /// <summary>What tells one from another; null what the kernel does not say, or not yet.</summary>
        private readonly record struct Marks(LinkKey? App, string? Exit, string? Network)
        {
            public static Marks Of(FlowRow row) => new(row.Names.Source.Key is { Kind: not Control.FlowOriginKind.System } or { Name: not "unknown" } ? row.Names.Source.Key : null,
                row.Flow.Route.Outbound.Length == 0 ? null : row.Flow.Route.Outbound, row.Flow.NetworkId);
            public int Said => (App is null ? 0 : 1) + (Exit is null ? 0 : 1) + (Network is null ? 0 : 1);
        }

        private readonly List<FlowRow> _rows = [first];
        private Marks _marks = Marks.Of(first);

        public string Key => _rows[0].Key;

        public bool Takes(FlowRow row)
        {
            static bool Same<T>(T? a, T? b) where T : class => a is null || b is null || a.Equals(b);
            var other = Marks.Of(row);
            return Same(_marks.App, other.App) && Same(_marks.Exit, other.Exit) && Same(_marks.Network, other.Network);
        }

        public void Add(FlowRow row)
        {
            var other = Marks.Of(row);
            _rows.Add(row);
            _marks = new(_marks.App ?? other.App, _marks.Exit ?? other.Exit, _marks.Network ?? other.Network);
        }

        /// <summary>The first that says the most, from the first try to the last.</summary>
        public FlowRow Row
        {
            get
            {
                if (_rows.Count == 1) return _rows[0];
                var most = _rows.MaxBy(r => Marks.Of(r).Said)!;
                return most with
                {
                    Flow = most.Flow with { StartedMs = _rows[0].Flow.StartedMs, EndedMs = _rows.Max(r => r.Flow.EndedMs ?? r.Flow.StartedMs) },
                    Tries = [.. _rows.Select(r => new FlowTry(r.Id, r.Flow.StartedMs, Split(r.Flow.Source).Port))],
                };
            }
        }
    }
}
