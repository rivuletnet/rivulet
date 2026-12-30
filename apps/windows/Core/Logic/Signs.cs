using Rivulet.Control;

namespace Rivulet;

public enum PageKind { Home, Nodes, Rules, Config, Insight, Logs, Tailscale, WireGuard, Settings }

/// <summary>
/// What each object looks like. It has one shape wherever it is shown, the one it has in Rivulet
/// on the other systems, and no two objects share one.
/// </summary>
public static class Signs
{
    /// <summary>Rivulet itself, and its home page.</summary>
    public static readonly Symbol Rivulet = new(null, Symbol.Wave(6.6) + Symbol.Wave(12) + Symbol.Wave(17.4), 1.9, true);

    public static readonly Symbol
        Node = new(null, Symbol.Circle(12, 5.5, 2.8) + Symbol.Circle(5.5, 18, 2.8) + Symbol.Circle(18.5, 18, 2.8) + "M10.7,8 L6.8,15.5 M13.3,8 L17.2,15.5 M8.3,18 L15.7,18", 1.85, true),
        Group = new("\uE8AB"),
        Rule = new(null, Symbol.Circle(8.5, 7.5, 2.7) + Symbol.Circle(15.5, 16.5, 2.7) + "M3,7.5 L5.8,7.5 M11.2,7.5 L21,7.5 M3,16.5 L12.8,16.5 M18.2,16.5 L21,16.5", 1.85, true),
        RuleSet = new(null, Symbol.Box(3.5, 7.6, 17, 15.4, 2.5) + "M5.8,4.4 L18.2,4.4 M8.1,1.2 L15.9,1.2"),
        Subscription = new("\uE753"),
        Config = new(null, "M6.5,1 L13.6,1 L20,7.4 L20,20.5 A2.5,2.5 0 0 1 17.5,23 L6.5,23 A2.5,2.5 0 0 1 4,20.5 L4,3.5 A2.5,2.5 0 0 1 6.5,1 Z M13.4,1.3 L13.4,6 A1.7,1.7 0 0 0 15.1,7.7 L19.7,7.7 M8,12.8 L16,12.8 M8,17.2 L16,17.2"),
        /// <summary>A configuration that follows another device's.</summary>
        Followed = new("\uE975"),
        Insight = new(null, "M2,12.5 L6.5,12.5 L10,4.5 L14,19.5 L17.5,11.5 L22,11.5", 1.85, true),
        Log = new(null, Symbol.Box(1, 3, 22, 18, 3) + "M5.6,8 L5.61,8 M5.6,12 L5.61,12 M5.6,16 L5.61,16 M9.2,8 L18.6,8 M9.2,12 L15.6,12 M9.2,16 L18.6,16"),
        /// <summary>A globe spanned by a net of points; the plain globe is <see cref="Site"/>.</summary>
        Tailscale = new(null, Symbol.Circle(12, 12, 11) + Symbol.Circle(7.4, 9.6, 0.9) + Symbol.Circle(16, 10.6, 0.9) + Symbol.Circle(12.4, 17.4, 0.9)
            + "M7.4,9.6 Q11.8,11.2 16,10.6 Q14.8,14.6 12.4,17.4 Q9,14.2 7.4,9.6 M7.4,9.6 Q8.6,4.4 12.4,1.2 M16,10.6 Q16.4,5.6 14.6,1.4 M7.4,9.6 Q4,8.4 2,7.4"
            + " M16,10.6 Q20,9.8 22,8 M12.4,17.4 Q8,18.4 3.6,17.4 M12.4,17.4 Q17.4,17.6 21,15.6 M12.4,17.4 L13.4,22.8"),
        WireGuard = new(null, "M12,1 C9.4,3 6.2,4 2.9,4.2 L2.9,11.4 C2.9,16.8 6.4,20.9 12,23 C17.6,20.9 21.1,16.8 21.1,11.4 L21.1,4.2 C17.8,4 14.6,3 12,1 Z M9.5,11 L9.5,8.8 A2.5,2.5 0 0 1 14.5,8.8 L14.5,11 "
            + Symbol.Box(8.7, 11.4, 6.6, 4.4, 0.4) + "M8.7,12.6 L15.3,12.6 M8.7,13.6 L15.3,13.6 M8.7,14.6 L15.3,14.6"),
        /// <summary>The network endpoints as a whole, of either kind.</summary>
        Endpoint = new("\uE968"),
        Dns = new(null, Symbol.Circle(10, 10, 9) + "M16.6,16.6 L23,23 M6.4,14.2 L10,5.6 L13.6,14.2 M7.7,11.3 L12.3,11.3"),
        /// <summary>A site, and an exit node, through which sites are reached.</summary>
        Site = new("\uE774"),
        Capture = new(null, "M5,17 L5,6.4 A3.5,3.5 0 0 1 12,6.4 L12,17.6 A3.5,3.5 0 0 0 19,17.6 L19,7 " + Symbol.Head(5, 18, 1) + Symbol.Head(19, 6, -1)),
        Settings = new("\uE713"),
        /// <summary>A paired device that looks at this one, and what shows a hidden text.</summary>
        Viewer = new("\uE7B3"),
        Reason = new("\uEA80"),
        /// <summary>The kernel is gone.</summary>
        Disconnected = new(null, Symbol.Circle(12, 12, 11) + "M5.6,14.4 L10,9.8 L14,14 L18.4,9.6 M5.6,14.4 L10.4,11 L14,13 L18.4,9.6");

    // Networks

    public static readonly Symbol Wifi = new("\uE701"), Wired = new("\uE839"), Cellular = new("\uEC3B"), OtherNetwork = new("\uE8CE");

    // Devices, each by what it is

    public static readonly Symbol
        Phone = new("\uE8EA"), Tablet = new("\uE70A"), Laptop = new("\uE7F8"), Desktop = new("\uE977"), Computer = new("\uE7F4"),
        Server = new(null, Symbol.Box(4, 4, 16, 7) + Symbol.Box(4, 13, 16, 7) + "M7.6,7.5 L7.7,7.5 M7.6,16.5 L7.7,16.5", 1.6, true);

    public static Symbol Of(PageKind page) => page switch
    {
        PageKind.Home => Rivulet, PageKind.Nodes => Node, PageKind.Rules => Rule, PageKind.Config => Config, PageKind.Insight => Insight, PageKind.Logs => Log,
        PageKind.Tailscale => Tailscale, PageKind.WireGuard => WireGuard, _ => Settings,
    };

    public static Symbol Of(NoticeTopic topic) => topic switch
    {
        NoticeTopic.Nodes => Node, NoticeTopic.Network => Wifi, NoticeTopic.Capture => Capture, NoticeTopic.Subscriptions => Subscription, NoticeTopic.RuleSets => RuleSet,
        NoticeTopic.Tailscale => Tailscale, NoticeTopic.TellsWhy => Reason, NoticeTopic.Devices => Viewer, NoticeTopic.Taildrop => Symbol.Folder, NoticeTopic.Update => Symbol.Download, _ => Disconnected,
    };

    public static Symbol Of(ConfigPart part) => part switch
    {
        ConfigPart.Subscriptions or ConfigPart.Managed => Subscription, ConfigPart.Nodes => Node, ConfigPart.Groups => Group, ConfigPart.Rules or ConfigPart.Final => Rule,
        ConfigPart.RuleSets => RuleSet, ConfigPart.Dns => Dns, ConfigPart.Endpoints => Endpoint, _ => Settings,
    };

    public static Symbol Of(LogKind kind) => kind switch
    {
        LogKind.Config => Config, LogKind.Node => Node, LogKind.RuleSet => RuleSet, LogKind.Tailscale => Tailscale, LogKind.Dns => Dns, LogKind.System => Settings, _ => Symbol.Lines,
    };

    /// <summary>A line of the log: its kind, unless it tells of another object of that kind.</summary>
    public static Symbol Of(LogEvent line) => line.About switch
    {
        ConclusionObjectKind.Subscription => Subscription, ConclusionObjectKind.Group => Group, ConclusionObjectKind.Site => Site, _ => Of(line.Kind),
    };

    public static Symbol Of(NetworkKind? network) => network switch
    {
        NetworkKind.Wifi => Wifi, NetworkKind.Wired => Wired, NetworkKind.Cellular => Cellular, _ => OtherNetwork,
    };

    /// <summary>A configuration by where it comes from.</summary>
    public static Symbol Of(ProfileInfo? profile) => profile?.Follows is not null ? Followed : profile?.Source is not null ? Subscription : Config;

    /// <param name="type">See <see cref="EndpointKind"/>.</param>
    public static Symbol OfEndpoint(string? type) => type switch { EndpointKind.Tailscale => Tailscale, EndpointKind.WireGuard => WireGuard, _ => Endpoint };

    /// <summary>What waits for the user, or holds now.</summary>
    public static Symbol Of(ActivityItem item, KernelStore store) =>
        item.Node is not null ? Node : item.About is { } about ? Of(about, store) : item.Topic is { } topic ? Of(topic) : Symbol.Warning;

    /// <summary>What a conclusion is about.</summary>
    public static Symbol Of(ConclusionObject about, KernelStore store) => about.Kind switch
    {
        ConclusionObjectKind.Node => Node, ConclusionObjectKind.Group => Group, ConclusionObjectKind.Network => Of(store.NetworkOf(about.Name)?.Kind),
        ConclusionObjectKind.RuleSet => RuleSet, ConclusionObjectKind.Subscription => Subscription, ConclusionObjectKind.Site => Site,
        ConclusionObjectKind.Endpoint => OfEndpoint(store.Summary.Find(about.Name)?.Type), ConclusionObjectKind.Device => Computer,
        _ => Symbol.Warning,
    };
}
