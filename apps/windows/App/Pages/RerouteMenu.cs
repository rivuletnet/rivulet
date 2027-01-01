using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>Sending a site another way for a while, from the menu of wherever it is listed.</summary>
public static class RerouteMenu
{
    /// <summary>The ways a site can go, the one it goes by now marked; with one chosen here, taking it back or keeping it.</summary>
    /// <param name="latest">A connection to it, when there is one.</param>
    public static MenuFlyoutSubItem? Of(FrameworkElement from, AppContext app, LinkPoint site, FlowRow? latest)
    {
        var store = app.Store;
        if (store.State != RunState.Running || site.Key.Axis != FlowAxis.Site) return null;
        var reroute = new Rerouting(store);
        var standing = reroute.Standing(site.Key.Name);
        string? now = standing is { } own ? DeviceShape.Text(own.Rule, "to") : latest is null ? null : Rerouting.Way(latest);
        IReadOnlyList<string> hosts = latest is null ? [] : [latest.Flow.RegistrableDomain ?? latest.Host];

        async void Send(string to)
        {
            if (await reroute.Send(site.Key.Name, hosts, to) is not { } made) return;
            app.Say(reroute.Said(site.Title, to, Life.Hour), L.Get("Undo"), async () =>
            {
                if (await reroute.Undo(made)) app.Say(Words.Reason("change.undone"), null, null);
            });
        }
        MenuFlyoutItemBase Way(string to) => Build.Radio(store.Summary.Label(to), to == now, () => Send(to));

        var menu = new MenuFlyoutSubItem { Text = L.Get("Reroute"), Icon = Symbol.Reroute.Icon() };
        var ways = store.Destinations.ToLookup(o => store.Summary.Find(o)?.Role is Role.Group or Role.Direct);
        foreach (string to in ways[true]) menu.Items.Add(Way(to));
        if (ways[false].Any())
        {
            var nodes = new MenuFlyoutSubItem { Text = L.Get("Nodes") };
            foreach (string to in ways[false]) nodes.Items.Add(Way(to));
            menu.Items.Add(nodes);
        }
        if (standing?.Overlay is { } overlay)
        {
            menu.Items.Add(new MenuFlyoutSeparator());
            if (Keep(from, app, overlay, site.Title) is { } keep) menu.Items.Add(keep);
            menu.Items.Add(Build.Item(L.Get("UndoReroute"), () => _ = reroute.Undo(overlay), Symbol.Undo));
        }
        return menu.Items.Count > 0 ? menu : null;
    }

    /// <summary>Makes a temporary rule one of the configuration's; null where it cannot be.</summary>
    /// <param name="title">What its site is called where it is listed.</param>
    public static MenuFlyoutItem? Keep(FrameworkElement from, AppContext app, Overlay overlay, string? title = null) =>
        new Rerouting(app.Store).Keeping(overlay) is null ? null : Build.Item(Life.Always.Label(), () => Keeping(from, app, overlay, title), Symbol.Check);

    public static async void Keeping(FrameworkElement from, AppContext app, Overlay overlay, string? title = null)
    {
        var store = app.Store;
        var reroute = new Rerouting(store);
        if (reroute.Keeping(overlay) is not { } edit) return;
        var desk = new EditDesk(store);
        if (desk.IsManaged)
        {
            string? consequence = null;
            await store.Perform(L.Get("CouldNotLoad"), async () => consequence = await desk.Consequence(edit));
            if (consequence is null || !await CustomizeDialog.Ask(from, consequence)) return;
        }
        string? said = reroute.Kept(overlay, title);
        if (await reroute.Keep(overlay, edit) && said is not null) app.Say(said, null, null);
    }
}
