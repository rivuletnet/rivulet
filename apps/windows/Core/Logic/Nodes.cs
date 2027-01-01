using Rivulet.Control;

namespace Rivulet;

/// <summary>What the nodes page lists: a group's members, a subscription's nodes, those of the provider the configuration follows as a whole, or everything.</summary>
public abstract record NodeScope
{
    public sealed record All : NodeScope;
    public sealed record Group(string Tag) : NodeScope;
    public sealed record Source(string Tag) : NodeScope;
    public sealed record Provider : NodeScope;

    /// <summary>The scope when it still exists, else the first group, the first source, or everything.</summary>
    public static NodeScope Resolve(NodeScope? wanted, IReadOnlyList<string> groups, IReadOnlyList<string> sources, bool provider = false) => wanted switch
    {
        All => wanted,
        Provider when provider => wanted,
        Group { Tag: var t } when groups.Contains(t) => wanted,
        Source { Tag: var t } when sources.Contains(t) => wanted,
        _ => groups.Count > 0 ? new Group(groups[0]) : sources.Count > 0 ? new Source(sources[0]) : new All(),
    };
}

public enum NodeOrder { Config, Latency, Name }

public static class Nodes
{
    /// <summary>What a way out is called wherever it shows: the built-in ones in words, anything else by its own name.</summary>
    public static string Label(string tag) => tag.ToLowerInvariant() switch { "direct" => Words.Direct, "block" => Words.Blocked, _ => tag };

    /// <summary>The same by what it is: a group goes by its friendly name.</summary>
    public static string Label(string tag, Role? role) => role == Role.Group ? GroupLabel(tag) : Label(tag);

    /// <summary>What a group is called: common tags have a friendly name. <see cref="ConfigSummary.Label"/> tells the two apart.</summary>
    public static string GroupLabel(string tag) => tag.ToLowerInvariant() switch
    {
        "proxy" or "proxies" or "select" or "selector" => L.Get("Proxy"),
        "udp" => "UDP",
        "auto" => Words.AutoGroup,
        "fallback" => L.Get("Fallback"),
        "streaming" or "media" => L.Get("Streaming"),
        "ai" or "openai" => "AI",
        "global" => Words.Global,
        _ => Label(tag),
    };

    public static string Label(NodeOrder order) => order switch { NodeOrder.Latency => L.Get("Latency"), NodeOrder.Name => L.Get("Name"), _ => L.Get("ConfigurationOrder") };

    /// <summary>A subscription's node without the subscription's name before it.</summary>
    public static string Short(string tag, IReadOnlyList<string> sources) =>
        sources.FirstOrDefault(s => tag.StartsWith(s + "/", StringComparison.Ordinal)) is { } source ? tag[(source.Length + 1)..] : tag;

    /// <summary>The tags that match the search, in the asked order. Those without a result come last by latency.</summary>
    public static List<string> Arrange(IEnumerable<string> tags, string search, NodeOrder order, Func<string, string> label, Func<string, LatencyResult?> latency)
    {
        string q = search.Trim();
        var found = tags.Where(t => q.Length == 0 || t.Contains(q, StringComparison.CurrentCultureIgnoreCase) || label(t).Contains(q, StringComparison.CurrentCultureIgnoreCase));
        return order switch
        {
            NodeOrder.Name => [.. found.OrderBy(label, StringComparer.CurrentCultureIgnoreCase)],
            NodeOrder.Latency => [.. found.OrderBy(t => Latency.Value(latency(t)) ?? double.MaxValue)],
            _ => [.. found],
        };
    }
}

/// <summary>The traffic a provider gives and until when, as it says.</summary>
public static class ProviderPlan
{
    /// <summary>What is left, and of how much.</summary>
    public static (double Left, double Total)? Allowance(UserInfo? info)
    {
        if (info is not { Total: > 0 and var total } u) return null;
        ulong left = total - Math.Min(total, u.Upload ?? 0);
        left -= Math.Min(left, u.Download ?? 0);
        return (left, total);
    }

    /// <summary>`剩余 12 GB / 100 GB · 2026年12月31日 到期`; empty when the provider says neither.</summary>
    public static string Text(UserInfo? info) => Words.Join(
        Allowance(info) is { } a ? L.F("Remaining", Format.Plan(a.Left), Format.Plan(a.Total)) : null,
        info?.Expire is > 0 and <= 253_402_300_799 and var at ? L.F("ExpiresOn", Format.Date(at * 1000)) : null);

    /// <summary>`2027-06-03 到期`, near as `4 天后到期` in the week before; that it is over after it.</summary>
    public static (string Text, bool Near)? Ending(UserInfo? info, ulong now)
    {
        if (Expired(info, now) is { } over) return (over, true);
        if (info?.Expire is not (> 0 and <= 253_402_300_799 and var at)) return null;
        double days = (at - now / 1000.0) / 86_400;
        if (days >= 7) return (L.F("ExpiresOn", Format.Date(at * 1000)), false);
        string when = days < 1 ? Format.Until(at * 1000, now) : L.F("InDays", Math.Ceiling(days));
        return (Words.Expires(when), true);
    }

    /// <summary>Says so of a provider whose subscription ran out.</summary>
    public static string? Expired(UserInfo? info, ulong now) => info?.Expire is > 0 and var at && at <= now / 1000 ? Words.Text(TextTable.Message, "import_expired") : null;
}

/// <summary>A subscription as `subscription.list` reports it.</summary>
public sealed record SourceOverview(SubscriptionStatus Status)
{
    public string Name => Status.Name;
    public bool IsLocal => Status.Type == RuleSetType.Local;
    public bool Failed => Status.Failed;
    public ulong? CurrentMs => Status.CurrentMs;

    /// <summary>`3 小时前更新`, or that the last update failed.</summary>
    public string? Updated(ulong now) => Status.UsingCachedContent ? Freshness.CachedDownload(Status.Code, Status.UpdatedMs, now) : Failed ? L.Get("UpdateFailure") : CurrentMs is { } at ? L.F("UpdatedAt", Format.Ago(at, now)) : IsLocal ? L.Get("LocalFile") : null;

    public string? Failure => Failed ? ReasonText.Of(Status.Code, Status.Params, Status.Error ?? L.Get("UpdateFailure")) : null;

    public string? Caption(ulong now) => !Failed && !Status.UsingCachedContent && ProviderPlan.Allowance(Status.Userinfo) is { } a ? L.Get("RemainingPrefix") + Format.Plan(a.Left) : Updated(now);
}

public static class Provider
{
    extension(ManagedStatus m)
    {
        /// <summary>What the provider calls itself, or its host.</summary>
        public string Called => m.Name ?? ImportPlan.Host(m.Source);
    }
}

/// <summary>
/// A subscription on the configuration page, whether nodes come from it or the whole configuration
/// does: its name, one line of what is left and until when, and why its last update failed.
/// </summary>
/// <param name="Said">What is left; when the provider says neither that nor an end, when it was last current.</param>
/// <param name="Ends">When it ends, after what is left.</param>
/// <param name="Near">That is soon, or was.</param>
/// <param name="Total">All there was of what is left.</param>
/// <param name="Left">What part of it is left.</param>
/// <param name="Failure">In a few words, and <paramref name="Why"/> in all of them.</param>
/// <param name="Address">The address is what the failure is about.</param>
/// <param name="More">What else is known of it.</param>
public sealed record SourceLine(string Name, string? Said, string? Ends, bool Near, string? Total, double? Left, string? Failure, string? Why, bool Address, string? More = null, string? Note = null)
{
    /// <param name="unasked">Why the kernel could not even be asked for it.</param>
    public static SourceLine Of(SourceOverview source, ulong now, string? unasked = null)
    {
        string? why = unasked ?? source.Failure;
        return Of(source.Name, source.Status.Userinfo, Current(source.CurrentMs, now), now) with
        {
            Note = unasked is null ? Freshness.CachedDownload(source.Status.Code, source.Status.UpdatedMs, now) : null,
            Failure = Failed(why), Why = why, Address = unasked is null && why is not null && ReasonText.BlamesAddress(source.Status.Code),
        };
    }

    /// <summary>The provider the whole configuration follows; its address is not the user's to change here.</summary>
    public static SourceLine Of(ManagedStatus m, ulong now)
    {
        string? note = Freshness.CachedDownload(m.Failure?.Code, m.UpdatedAtMs, now);
        string? why = note is null && m.Failure is { } f ? ReasonText.Of(f.Code, f.Params, f.Error) : null;
        string? read = m.Pending is { } p ? ReasonText.Of(p.Code, p.Params, p.Reason) : Current(m.CurrentMs, now);
        return Of(m.Called, m.Userinfo, read, now) with
        {
            Note = note, Failure = Failed(why), Why = why is null ? null : L.F("Retrying", why, Format.Until(m.Failure!.NextAttemptMs, now)),
            More = Words.Join(ConfigText.Format(m.Format), read, m.UpdateIntervalMs is { } every ? L.F("CheckEvery", Format.Interval(every)) : null),
        };
    }

    private static SourceLine Of(string name, UserInfo? info, string? read, ulong now)
    {
        var left = ProviderPlan.Allowance(info);
        var ends = ProviderPlan.Ending(info, now);
        return new(name, left is { } a ? L.F("RemainingValue", Format.Plan(a.Left)) : ends is null ? read : null, ends?.Text, ends?.Near == true, left is { } b ? L.F("TotalValue", Format.Plan(b.Total)) : null, left is { } c ? c.Left / c.Total : null, null, null, false);
    }

    private static string? Current(ulong? at, ulong now) => at is { } ms ? L.F("UpdatedAt", Format.Ago(ms, now)) : null;
    private static string? Failed(string? why) => why is null ? null : L.F("UpdateFailed", ReasonText.Briefly(why));
}
