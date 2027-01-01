using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Shapes;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>
/// The devices paired with this computer: how each stands, what it follows here or this
/// computer there, and whether either can look at the other.
/// </summary>
public sealed partial class DevicesCard : Grid
{
    private readonly AppContext _app;
    private readonly StackPanel _rows = new();
    private readonly TextBlock _problem = Build.Wrapping("", 12.5, Theme.Danger);
    private readonly ProgressRing _busy = new() { Width = 14, Height = 14, MinWidth = 0, MinHeight = 0 };
    private readonly Button _add;
    private readonly Ticker _unmark;
    private string? _said;
    /// <summary>The device to bring into sight once it is listed, and the one that stands out for having been.</summary>
    private string? _wanted, _marked;

    private KernelStore Store => _app.Store;

    public DevicesCard(AppContext app)
    {
        _app = app;
        _add = Build.Quiet(Build.Text(Words.Text(TextTable.Message, "link_add"), 13, Theme.AccentText), null, 6);
        _add.Height = 28;
        _add.Margin = new(0);
        _add.Click += (_, _) => new MenuFlyout
        {
            Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.BottomEdgeAlignedRight,
            Items =
            {
                Build.Item(Words.Text(TextTable.Message, "link_show_code"), () => PairingDialog.Show(this, Store), Symbol.QrCode),
                Build.Item(Words.Text(TextTable.Message, "link_enter_code"), () => JoinDialog.Show(this, app, null, follow: false), Symbol.Keyboard),
            },
        }.ShowAt(_add);
        var head = Build.Columns("*,auto,auto", 10, Build.Text(Title, 14, null, Build.Semibold), _busy, _add);
        head.Margin = new(16, 0, 10, 0);
        head.Height = 40;
        _problem.Margin = new(16, 0, 16, 10);
        _problem.IsTextSelectionEnabled = true;
        _unmark = new(TimeSpan.FromSeconds(2), () => Mark(null), once: true);
        Children.Add(new Border { Style = Build.Style("Card"), Child = new StackPanel { Padding = new(0, 4, 0, 4), Children = { head, _problem, _rows } } });
    }

    private static readonly string Title = L.Get("Devices");

    private static Symbol Sign(LinkPlatform platform) => platform switch
    {
        LinkPlatform.Ios or LinkPlatform.Android => Signs.Phone, LinkPlatform.Macos => Signs.Laptop, LinkPlatform.Linux => Signs.Server, _ => Signs.Desktop,
    };

    internal static FrameworkElement Icon(LinkPlatform platform, double size, Tint tint) => Sign(platform).View(size, tint).Align(HorizontalAlignment.Center);

    /// <summary>Shows how things stand now; a row that says the same stays, with its open menu.</summary>
    public void Fill()
    {
        bool open = Store.Status.IsOpen;
        IsEnabledAll(open && !Store.LinkBusy);
        _busy.IsActive = Store.LinkBusy;
        _problem.Text = open ? Store.LinkError ?? (Store.Links?.Listener?.Problem is { } p ? DeviceLinks.Text(p) : "") : "";
        _problem.Visibility = _problem.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        // The devices dial this computer: with its kernel gone, how they stand is not known.
        var peers = open && Store.Links is { } links ? LinkPeer.All(links) : [];
        var facts = peers.Select(Facts).ToList();
        string said = string.Join('\n', facts);
        if (said == _said)
        {
            Bring();
            return;
        }
        _said = said;
        _rows.Children.Clear();
        foreach (var (peer, fact) in peers.Zip(facts))
        {
            _rows.Children.Add(Build.Rule().Margin(16, 0, 16, 0));
            _rows.Children.Add(Row(peer, fact));
        }
        Mark(_marked);
        Bring();
    }

    /// <summary>Shows where a device is, now or once it is listed.</summary>
    public void Reveal(string device)
    {
        _wanted = device;
        Bring();
    }

    private void Bring()
    {
        if (_wanted is null || _rows.Children.OfType<Grid>().FirstOrDefault(r => r.Tag as string == _wanted) is not { } row) return;
        Mark(_wanted);
        _wanted = null;
        _unmark.Start();
        // It has no place yet in a page that only just opens.
        DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, () => row.StartBringIntoView());
    }

    private void Mark(string? device)
    {
        _marked = device;
        foreach (var row in _rows.Children.OfType<Grid>()) row.Background = (device is not null && row.Tag as string == device ? Theme.Accent.Fade(0.1, 0.16) : Theme.Accent.Fade(0)).Brush;
    }

    private void IsEnabledAll(bool on)
    {
        _add.IsEnabled = on;
        _rows.IsHitTestVisible = on;
    }

    /// <param name="Following">The configuration there that the one in use here follows.</param>
    /// <param name="Follows">The configuration here that it follows.</param>
    /// <param name="MayFollow">Whether it can follow this computer; null for one that never will.</param>
    /// <param name="Lets">That it can be looked at.</param>
    /// <param name="May">That it can look at this computer.</param>
    private sealed record Fact(string Id, string Name, LinkPlatform Platform, string State, DeviceLinks.Tone Tone, bool CanFollow, string? Following, string? Follows, bool? MayFollow, string? Lets, string? May);

    private Fact Facts(LinkPeer peer)
    {
        ulong now = Clock.Now;
        var device = peer.Device;
        return new(peer.Id, device.Name, device.Platform, DeviceLinks.State(device, now), DeviceLinks.ToneOf(device.State), peer.Host is { State: not LinkState.Removed },
            Store.Follow is { } f && f.Source.Device == peer.Id ? f.Source.Profile : null, peer.Guest?.Follows, peer.Guest is { } guest ? guest.MayFollow == true : null, DeviceLinks.Lets(device), DeviceLinks.May(device, Store.Looks(peer.Id), now));
    }

    private Grid Row(LinkPeer peer, Fact fact)
    {
        var name = Build.Text(fact.Name, 13.5).Whole();
        FrameworkElement state = Build.Text(fact.State, 12, Theme.Caption);
        if (fact.Tone == DeviceLinks.Tone.Connected) state = Build.Row(6, new Ellipse { Width = 7, Height = 7, Fill = Theme.Ok.Brush, VerticalAlignment = VerticalAlignment.Center }, state);
        if (fact.Tone == DeviceLinks.Tone.Refused) state = Build.Row(6, Symbol.Warning.View(12, Theme.Warning), state);
        var words = Build.Column(3, Build.Columns("*,auto", 8, name, state));
        words.VerticalAlignment = VerticalAlignment.Center;
        static Grid Small(Symbol symbol, string text, Tint? tint = null)
        {
            var row = Build.Columns("auto,*", 5, symbol.View(11, tint ?? Theme.T3), Build.Text(text, 12, tint ?? Theme.Caption).Whole());
            return row;
        }
        if (fact.Following is { } following) words.Children.Add(Small(Signs.Followed, DeviceLinks.Follows(following)));
        if (fact.Follows is { } follows) words.Children.Add(Small(Signs.Config, follows));
        if (fact.May is { } may) words.Children.Add(Small(Symbol.Unlock, may, Theme.Temporary.Mix(Theme.T1, 0.45, 0)));
        if (fact.Lets is { } lets) words.Children.Add(Small(Signs.Viewer, lets));
        var ends = Build.Row(0);
        if (fact.Lets is not null)
        {
            // With the kernel itself while no terminal finds the command.
            string command = DeviceLinks.Command(peer.Device, Store.Links, _app.Command is { On: false, Other: null, Program: { } program } ? program : null);
            var copy = Build.IconButton(Symbol.Terminal, Words.Text(TextTable.Message, "link_copy_command"), null, 14, 30);
            ToolTipService.SetToolTip(copy, command);
            copy.Click += async (_, _) =>
            {
                Build.Copy(command);
                copy.Content = Symbol.Check.View(14, Theme.Ok);
                await Task.Delay(1400);
                copy.Content = Symbol.Terminal.View(14, Theme.T2);
            };
            ends.Children.Add(copy);
        }
        var more = Build.IconButton(Symbol.More, L.F("Manage", fact.Name), null, 14, 30);
        more.Click += (_, _) => Menu(peer, fact).ShowAt(more);
        ends.Children.Add(more);
        ends.VerticalAlignment = VerticalAlignment.Center;
        var row = Build.Columns("20,*,auto", 10, Icon(fact.Platform, 15, Theme.T2), words, ends);
        row.Tag = peer.Id;
        row.MinHeight = 44;
        row.Padding = new(16, words.Children.Count > 1 ? 8 : 0, 10, words.Children.Count > 1 ? 8 : 0);
        return row;
    }

    private MenuFlyout Menu(LinkPeer peer, Fact fact)
    {
        var menu = new MenuFlyout { Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.BottomEdgeAlignedRight };
        if (fact.CanFollow) menu.Items.Add(Build.Item(L.Get("FollowConfiguration"), () => JoinDialog.Show(this, _app, peer.Host), Signs.Followed));
        if (fact.Tone != DeviceLinks.Tone.Refused)
        {
            if (fact.CanFollow) menu.Items.Add(new MenuFlyoutSeparator());
            menu.Items.Add(Build.Toggle(Words.Text(TextTable.Message, "link_lets_look"), fact.May is not null, on => _ = Store.LetLook(peer.Id, on)));
            if (fact.MayFollow is { } follow) menu.Items.Add(Build.Toggle(Words.Text(TextTable.Message, "link_allow_follow"), follow, on => _ = Store.LetFollow(peer.Id, on)));
            menu.Items.Add(new MenuFlyoutSeparator());
        }
        menu.Items.Add(Build.Item(L.Get("Rename"), () => Rename(fact), Symbol.Rename));
        menu.Items.Add(Build.Item(L.Get("Remove"), () => Remove(fact), Symbol.Delete));
        return menu;
    }

    private async void Rename(Fact fact)
    {
        if (!EditorDialog.CanOpen(this)) return;
        var box = new TextBox { Text = fact.Name, SelectionStart = fact.Name.Length, Width = 320, IsSpellCheckEnabled = false }.Named(L.Get("Name"));
        var dialog = new ContentDialog { XamlRoot = XamlRoot, RequestedTheme = ActualTheme, Title = L.Get("RenameAction"), Content = box, PrimaryButtonText = L.Get("RenameAction"), CloseButtonText = L.Get("Cancel"), DefaultButton = ContentDialogButton.Primary };
        if (await dialog.ShowAsync() == ContentDialogResult.Primary && box.Text.Trim() != fact.Name) await Store.RenameLink(fact.Id, box.Text);
    }

    private async void Remove(Fact fact)
    {
        if (!EditorDialog.CanOpen(this)) return;
        var dialog = new ContentDialog
        {
            XamlRoot = XamlRoot, RequestedTheme = ActualTheme, Title = Words.Text(TextTable.Message, "link_remove", new Dictionary<string, string> { ["device"] = fact.Name }),
            Content = Words.Text(TextTable.Message, "link_remove/body"), PrimaryButtonText = L.Get("RemoveAction"), CloseButtonText = L.Get("Cancel"), DefaultButton = ContentDialogButton.Close,
        };
        if (await dialog.ShowAsync() == ContentDialogResult.Primary) await Store.RemoveLink(fact.Id);
    }
}
