using Rivulet.Control;

namespace Rivulet.App;

/// <summary>The pages there are. One that is not made yet has no row in the sidebar.</summary>
public static class Pages
{
    private static readonly Dictionary<PageKind, (string Title, Func<AppContext, Page> Make)> All = new()
    {
        [PageKind.Home] = (L.Get("Home"), app => new HomePage(app)),
        [PageKind.Nodes] = (L.Get("Nodes"), app => new NodesPage(app)),
        [PageKind.Rules] = (L.Get("Rules"), app => new RulesPage(app)),
        [PageKind.Config] = (L.Get("Configuration"), app => new ConfigPage(app)),
        [PageKind.Insight] = (L.Get("Insights"), _ => throw new InvalidOperationException("It has a window of its own.")),
        [PageKind.Logs] = (L.Get("Logs"), app => new LogsPage(app)),
        [PageKind.Tailscale] = ("Tailscale", app => new TailscalePage(app)),
        [PageKind.WireGuard] = ("WireGuard", app => new WireGuardPage(app)),
        [PageKind.Settings] = (L.Get("Settings"), app => new SettingsPage(app)),
    };

    /// <summary>Where to look at what a conclusion is about; the home page when nothing shows it better.</summary>
    /// <param name="endpoint">The type of an endpoint that has a page.</param>
    public static (PageKind Page, object? Target) For(NoticeAim aim, Func<string, string?> endpoint) => aim.About switch
    {
        _ when aim.Viewer is { } device => (PageKind.Settings, SettingsPage.DeviceTarget + device),
        { Kind: ConclusionObjectKind.Node or ConclusionObjectKind.Group, Name: var name } => (PageKind.Nodes, name),
        { Kind: ConclusionObjectKind.Subscription, Name: var name } => aim.Managed ? (PageKind.Config, null) : (PageKind.Nodes, new NodeScope.Source(name)),
        { Kind: ConclusionObjectKind.RuleSet, Name: var name } => (PageKind.Rules, RulesPage.SetTarget + name),
        { Kind: ConclusionObjectKind.Network, Name: var id } => (PageKind.Insight, new NetworkPoint(id)),
        { Kind: ConclusionObjectKind.Site, Name: var site } => (PageKind.Insight, new LinkPoint(LinkKey.Site(site), Words.Site(site))),
        { Kind: ConclusionObjectKind.App } => (PageKind.Insight, InsightView.Discoveries),
        { Kind: ConclusionObjectKind.Endpoint, Name: var name } when endpoint(name) is { } type => (For(type), name),
        _ => (PageKind.Home, null),
    };

    /// <summary>The page of an endpoint type (<see cref="EndpointKind"/>).</summary>
    public static PageKind For(string endpointType) => endpointType == EndpointKind.Tailscale ? PageKind.Tailscale : PageKind.WireGuard;
    /// <summary>The endpoint type a page shows; the page's target is then the endpoint's name.</summary>
    public static string? EndpointType(PageKind page) => page switch { PageKind.Tailscale => EndpointKind.Tailscale, PageKind.WireGuard => EndpointKind.WireGuard, _ => null };

    public static WashReach Wash(PageKind page) => page switch
    {
        PageKind.Home => WashReach.Far, PageKind.Rules or PageKind.Config or PageKind.Insight or PageKind.Logs => WashReach.Bar, _ => WashReach.Near,
    };

    /// <summary>The app's own, as three numbers.</summary>
    public static string Version { get; } = typeof(Pages).Assembly.GetName().Version!.ToString(3);

    public static bool Ready(PageKind page) => All.ContainsKey(page);
    public static string Title(PageKind page) => All[page].Title;
    public static Page Make(PageKind page, AppContext app) => All[page].Make(app);
}
