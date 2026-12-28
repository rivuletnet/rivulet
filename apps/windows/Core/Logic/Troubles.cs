using Rivulet.Control;

namespace Rivulet;

/// <summary>What a connection, an app, a site or an outbound is caught in: a problem that 发现 lists, and what it does to it.</summary>
public sealed record Trouble(InsightProblem Problem, InsightCondition Condition)
{
    public static Trouble? Worse(Trouble? a, Trouble? b) =>
        a is null || b is null ? a ?? b : b.Condition == InsightCondition.Failing && a.Condition != InsightCondition.Failing ? b : a;
}

/// <summary>
/// The problems given that are going on, asked by everything that marks a connection or what it
/// is of. So the mark beside a name, the red of a connection and that of the count of the failed
/// ones never disagree, and nothing is red while 发现 says that nothing is wrong.
/// </summary>
public sealed class Troubles
{
    public static readonly Troubles None = new([]);

    private readonly Dictionary<LinkKey, Trouble> _named = [];
    private readonly Dictionary<string, Trouble> _networks = [];

    public Troubles(IEnumerable<InsightProblem> problems)
    {
        foreach (var problem in problems.Where(p => p.IsRunning && p.Tone != ProblemTone.Note))
        {
            var trouble = new Trouble(problem, problem.Kind == InsightProblemKind.Failing ? InsightCondition.Failing : InsightCondition.Slow);
            if (problem.Object.Kind == ConclusionObjectKind.Network) _networks[problem.Object.Name] = trouble;
            else if (problem.Kind is InsightProblemKind.Failing or InsightProblemKind.Slow && problem.Point is { } point) Mark(point, trouble);
            foreach (var site in problem.Sites ?? []) if (site.Condition != InsightCondition.Fine) Mark(LinkKey.Site(site.Site.Key), new(problem, site.Condition));
        }
    }

    private void Mark(LinkKey key, Trouble trouble) => _named[key] = Trouble.Worse(_named.GetValueOrDefault(key), trouble)!;

    /// <summary>What a site or an outbound is caught in by itself.</summary>
    public Trouble? At(LinkKey key) => _named.GetValueOrDefault(key);

    public IReadOnlyDictionary<LinkKey, InsightCondition> Conditions => _named.ToDictionary(n => n.Key, n => n.Value.Condition);

    /// <summary>
    /// The one a connection failed in. Null for one that did not fail, and for one that failed
    /// with nothing listed: then it is no more than a connection that failed.
    /// </summary>
    public Trouble? Of(FlowRow row)
    {
        if (row.Outcome != FlowOutcome.Failed) return null;
        var site = At(row.Names.Site.Key) ?? (row.Flow.Target is { } target ? At(LinkKey.Site(target.Key)) : null);
        return Trouble.Worse(site, At(row.Names.Exit.Key)) ?? (row.Flow.NetworkId is { } network ? _networks.GetValueOrDefault(network) : null);
    }

    /// <summary>
    /// What marks a name: what it is caught in by itself, else the worst that one of its
    /// connections failed in. While it has any that failed, it is marked exactly when one of
    /// them is red.
    /// </summary>
    public Trouble? Of(LinkKey key, IEnumerable<FlowRow> rows) => At(key) ?? rows.Select(Of).Aggregate((Trouble?)null, Trouble.Worse);
}
