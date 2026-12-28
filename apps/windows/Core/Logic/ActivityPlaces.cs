using Rivulet.Control;

namespace Rivulet;

/// <summary>A network whose discoveries are to be shown.</summary>
public sealed record NetworkPoint(string Id);

/// <summary>Where an event of the last hour is told in full.</summary>
public abstract record ActivityPlace
{
    /// <summary>A page, at what it is about.</summary>
    public sealed record At(PageKind Page, object? Target = null) : ActivityPlace;
    /// <summary>Where a notification of the same would lead.</summary>
    public sealed record About(NoticeAim Aim) : ActivityPlace;

    public static readonly ActivityPlace Logs = new At(PageKind.Logs), Home = new At(PageKind.Home), Provider = new At(PageKind.Config);

    /// <param name="role">What an outbound is, as far as it is known.</param>
    public static ActivityPlace Of(TimelineEntry entry, Func<string, Role?> role) => entry.Event switch
    {
        Event.ConclusionStarted { Data: var c } => Of(c.Kind, c.Object, c.Args, entry.NetworkId, role),
        Event.ConclusionUpdated { Data: var c } => Of(c.Kind, c.Object, c.Args, entry.NetworkId, role),
        Event.ConclusionEnded { Data: var c } => Of(c.Kind, c.Object, c.Args, entry.NetworkId, role),
        Event.ConfigApplied or Event.ProfileChanged or Event.OverlayAdded or Event.OverlayRemoved or Event.OverlayExpired or Event.OverlayInvalidated => new At(PageKind.Config, VersionAim.Of(entry)),
        Event.ConfigProblem or Event.ManagedPending or Event.ManagedFailed or Event.FollowChanged => Provider,
        Event.SelectorChanged { Data.Group: var group } => new At(PageKind.Nodes, group),
        Event.ModeChanged or Event.CaptureChanged => Home,
        Event.InsightFindingStarted { Data: var f } => Of(f, role),
        Event.InsightFindingEnded { Data: var f } => Of(f, role),
        Event.GroupSwitched { Data: var g } => entry.NetworkId is { } network && (g.Member ?? g.Previous) is { } node ? Exit(node, network, role) : new At(PageKind.Nodes, g.Group),
        Event.NetworkChanged { Data.Network: { } n } => Network(n.Id),
        _ => Logs,
    };

    private static ActivityPlace Of(ConclusionKind kind, ConclusionObject about, IReadOnlyDictionary<string, string>? args, string? network, Func<string, Role?> role)
    {
        string name = about.Name;
        return kind switch
        {
            ConclusionKind.CaptureExternal => Home,
            ConclusionKind.ManagedFailed => Provider,
            ConclusionKind.FlowLimit => new At(PageKind.Insight, InsightModel.ActiveTarget),
            ConclusionKind.StateNotSaved => Logs,
            ConclusionKind.DeviceViewing => new About(new(Viewer: args?.GetValueOrDefault("device") ?? name)),
            ConclusionKind.ChangeLeft => ulong.TryParse(args?.GetValueOrDefault("change"), out ulong change) ? new About(new(Change: change)) : Provider,
            _ => about.Kind switch
            {
                ConclusionObjectKind.Subscription => args?.GetValueOrDefault("managed") == "true" ? Provider : new At(PageKind.Nodes, name),
                ConclusionObjectKind.RuleSet or ConclusionObjectKind.Endpoint => new About(new(about)),
                ConclusionObjectKind.Group => new At(PageKind.Nodes, name),
                ConclusionObjectKind.Node => Exit(name, network, role),
                ConclusionObjectKind.Site => Site(name, args?.GetValueOrDefault("site_name")),
                ConclusionObjectKind.App => new At(PageKind.Insight, new LinkPoint(new(FlowAxis.Source, name, FlowOriginKind.App), Flows.Origin(FlowOriginKind.App, name, null))),
                ConclusionObjectKind.Network when (name.Length > 0 ? name : network) is { } id => Network(id),
                _ => Logs,
            },
        };
    }

    private static ActivityPlace Of(InsightFinding f, Func<string, Role?> role)
    {
        var key = f.Evidence.FirstOrDefault()?.Key;
        return f.Cause?.Kind switch
        {
            InsightCauseKind.LocalNetwork or InsightCauseKind.Dns => Network(f.Network),
            InsightCauseKind.Outbound => (f.Cause.Outbound ?? key?.Outbound) is { } node ? Exit(node, f.Network, role) : Logs,
            _ when (f.Cause?.Service ?? key?.Name) is { } site => Site(site, f.Cause?.SiteName),
            _ => key?.Outbound is { } way ? Exit(way, f.Network, role) : Network(f.Network),
        };
    }

    private static ActivityPlace Network(string id) => new At(PageKind.Insight, new NetworkPoint(id));

    private static ActivityPlace Site(string name, string? title) => new At(PageKind.Insight, new LinkPoint(LinkKey.Site(name), title ?? Words.Site(name)));

    /// <summary>A node, or the network where connections go out directly.</summary>
    private static ActivityPlace Exit(string name, string? network, Func<string, Role?> role) => role(name) switch
    {
        Role.Group => new At(PageKind.Nodes, name),
        Role.Direct when network is not null => Network(network),
        var known => new At(PageKind.Insight, LinkPoint.Exit(name, Nodes.Label(name, known))),
    };
}
