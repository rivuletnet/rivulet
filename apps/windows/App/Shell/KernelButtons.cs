using Rivulet.Control;

namespace Rivulet.App;

/// <summary>What the kernel's buttons do, in the title bar's list and on a notification.</summary>
public static class KernelButtons
{
    /// <param name="aim">What the button is on.</param>
    /// <returns>Null for a button this app does not know, or without what it needs.</returns>
    public static Func<Task>? For(AppContext app, ConclusionButton button, NoticeAim aim)
    {
        string name = aim.About?.Name ?? "";
        Func<Task> Go(PageKind page, object? target) => () =>
        {
            app.Go(page, target);
            return Task.CompletedTask;
        };
        return button switch
        {
            ConclusionButton.OpenGroup => Go(PageKind.Nodes, name.Length > 0 ? name : null),
            ConclusionButton.OpenRuleSet => Go(PageKind.Rules, RulesPage.SetTarget + name),
            ConclusionButton.OpenSubscription => Go(aim.Managed ? PageKind.Config : PageKind.Nodes, null),
            ConclusionButton.OpenDevice when aim.Viewer is { } device => Go(PageKind.Settings, SettingsPage.DeviceTarget + device),
            ConclusionButton.OpenChange when aim.Change is { } change => () =>
            {
                app.ShowChange(change);
                return Task.CompletedTask;
            },
            ConclusionButton.RestoreCapture => app.Store.RestoreCapture,
            ConclusionButton.TemporaryDirect => app.Store.Bypass,
            ConclusionButton.RetryManaged => app.Store.UpdateProvider,
            ConclusionButton.Login when aim.Url is { } url => () =>
            {
                Native.OpenLink(url);
                return Task.CompletedTask;
            },
            ConclusionButton.Login when aim.About?.Kind == ConclusionObjectKind.Endpoint => () => app.Endpoints.LogIn(name),
            _ => null,
        };
    }
}
