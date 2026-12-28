using Rivulet.Control;

namespace Rivulet;

/// <summary>What connections are told apart by: who made them, where they go and how they leave.</summary>
public enum FlowAxis { Source, Site, Exit }

/// <summary>Who or what it is. Two apps can be called the same, and a site is one under several domains.</summary>
public sealed record LinkKey(FlowAxis Axis, string Name, FlowOriginKind? Kind = null)
{
    /// <summary>Refused connections leave through nothing.</summary>
    public static readonly LinkKey Refused = new(FlowAxis.Exit, "");

    /// <summary>What the kernel calls the source of connections whose app it could not tell.</summary>
    public static readonly LinkKey UnknownProcess = new(FlowAxis.Source, "unknown", FlowOriginKind.System);

    /// <summary>The kernel's own connections, such as for the icons of sites.</summary>
    public bool IsOwn => Kind == FlowOriginKind.Rivulet;

    public static LinkKey Site(string key) => new(FlowAxis.Site, key);
    public static LinkKey Exit(string tag) => new(FlowAxis.Exit, tag);
}

/// <summary>An app, a site or an outbound by the name it shows.</summary>
public sealed record LinkPoint(LinkKey Key, string Title)
{
    public FlowAxis Axis => Key.Axis;

    public static LinkPoint Of(FlowOrigin o) => new(new(FlowAxis.Source, o.Key, o.Kind), Flows.Origin(o));
    public static LinkPoint Of(SiteKey site) => new(LinkKey.Site(site.Key), site.Name ?? site.Key);
    public static LinkPoint Exit(string tag, string label) => new(LinkKey.Exit(tag), label);
}
