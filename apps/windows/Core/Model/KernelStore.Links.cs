using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>The devices paired with this computer, and how the configuration in use follows one of them.</summary>
public sealed partial class KernelStore
{
    /// <summary>What a paired device can be let do here.</summary>
    private enum Leave { Look, Follow }

    private int _linksRead, _followRead;
    private LinkStatus? _links;
    /// <summary>The switches turned here that the kernel did not answer yet.</summary>
    private readonly Dictionary<(string Id, Leave What), bool> _turned = [];

    /// <summary>Null for a kernel without paired devices, and until it is read. A switch just turned shows as it was turned.</summary>
    public LinkStatus? Links
    {
        get => _turned.Count == 0 ? _links : _links is null ? null : _links with { Devices = [.. _links.Devices.Select(Turned)] };
        private set => _links = value;
    }
    /// <summary>A change to the paired devices is on its way.</summary>
    public bool LinkBusy { get; private set; }
    public string? LinkError { get; private set; }
    /// <summary>How the configuration in use follows another device's; null when it does not.</summary>
    public FollowStatus? Follow { get; private set; }
    public bool FollowBusy { get; private set; }
    public string? FollowError { get; private set; }

    /// <summary>
    /// Whether the configuration in use follows another device's: its rules, groups and DNS
    /// are that device's, and nodes, endpoints and subscriptions can be added to it here.
    /// </summary>
    public bool Followed => FollowedFile.Follows(Config?.File.Config);

    /// <summary>Whether the node, endpoint or subscription in effect by this name can be changed here.</summary>
    public bool Editable(string name) => !Followed || FollowedFile.Added(Config!.File.Config).Contains(name) && Follow?.LeftOut?.Any(l => l.Name == name && l.Cause == FollowLeftOutCause.NameTaken) != true;

    /// <summary>Whether the file has something of this name that is not what is in effect, if anything is.</summary>
    public bool WithoutEffect(FollowAdded kind, string name) => Followed && Follow?.LeftOut?.Any(l => l.Kind == kind && l.Name == name && l.Cause != FollowLeftOutCause.GroupGone) == true;
    public bool WithoutEffect(string section, string name) => section switch { "nodes" => WithoutEffect(FollowAdded.Node, name), "subscriptions" => WithoutEffect(FollowAdded.Subscription, name), "endpoints" => WithoutEffect(FollowAdded.Endpoint, name), _ => false };

    /// <summary>The names nothing new can have.</summary>
    public HashSet<string> Taken
    {
        get
        {
            var taken = ComponentChange.Names(Summary.Config);
            if (Followed) taken.UnionWith(ComponentChange.Names(Config!.File.Config));
            return taken;
        }
    }

    public async Task LoadLinks()
    {
        int read = ++_linksRead;
        var status = await Try(Methods.LinkStatus);
        if (read != _linksRead) return;
        Links = status;
        Raise();
    }

    public async Task LoadFollow()
    {
        int read = ++_followRead;
        var status = await Try(Methods.FollowStatus);
        if (read != _followRead) return;
        Follow = status;
        Raise();
    }

    /// <summary>Gives a paired device another name here; empty goes back to its own.</summary>
    public Task RenameLink(string id, string name) => ChangeLinks(L.Get("RenameFailed"), () => Connection.Call(Methods.LinkRename, new LinkRename { Device = id, Name = name.Trim() }));
    public Task RemoveLink(string id) => ChangeLinks(L.Get("RemoveFailed"), () => Connection.Call(Methods.LinkRemove, new LinkTarget { Device = id }));
    /// <summary>Whether a device looks at this computer now.</summary>
    public bool Looks(string id) => Attention.Any(a => a is AttentionItem.DeviceViewing { Data: { LookedMs: null } v } && v.Device == id);
    /// <summary>Lets a device look at this computer, or not any more.</summary>
    public Task LetLook(string id, bool on) => Turn(id, Leave.Look, on);
    /// <summary>Lets a device follow the configurations of this computer, or not any more.</summary>
    public Task LetFollow(string id, bool on) => Turn(id, Leave.Follow, on);

    private LinkedDevice Turned(LinkedDevice d)
    {
        if (_turned.TryGetValue((d.Id, Leave.Look), out bool look)) d = d with { Access = look ? (d.Access ?? new()) with { Manage = null } : null };
        return d.Role == LinkRole.Guest && _turned.TryGetValue((d.Id, Leave.Follow), out bool follow) ? d with { MayFollow = follow } : d;
    }

    /// <summary>Shows a switch as it was turned at once; when the kernel does not do it, it goes back and says why.</summary>
    private async Task Turn(string id, Leave what, bool on)
    {
        bool asking = _turned.ContainsKey((id, what));
        _turned[(id, what)] = on;
        LinkError = null;
        Raise();
        // The one before sees to it when it is answered.
        if (asking) return;
        bool asked;
        do
        {
            asked = _turned[(id, what)];
            var method = (what, asked) switch
            {
                (Leave.Look, true) => Methods.LinkAllow, (Leave.Look, false) => Methods.LinkDisallow, (_, true) => Methods.LinkAllowFollow, _ => Methods.LinkDisallowFollow,
            };
            LinkError = await Wrong(asked ? L.Get("OpenFailed") : L.Get("CloseFailed"), () => Connection.Call(method, new LinkTarget { Device = id }));
            await LoadLinks();
        }
        while (LinkError is null && _turned[(id, what)] != asked);
        _turned.Remove((id, what));
        Raise();
    }

    private async Task ChangeLinks(string failure, Func<Task> body)
    {
        if (LinkBusy) return;
        (LinkBusy, LinkError) = (true, null);
        Raise();
        LinkError = await Wrong(failure, body);
        LinkBusy = false;
        await LoadLinks();
    }

    /// <summary>Asks the followed device for a newer version now. It may have to be dialled first.</summary>
    public Task UpdateFollow() => ChangeFollow(L.Get("CheckFailed"), async () => Follow = await Connection.Call(Methods.FollowUpdate, new Empty(), TimeSpan.FromSeconds(40)));

    /// <summary>Makes the configuration an ordinary one of this computer.</summary>
    public Task StopFollowing(string name) => ChangeFollow(L.Get("CouldNotStopFollowing"), async () =>
    {
        await Connection.Call(Methods.FollowStop, new ProfileName { Name = name });
        await Task.WhenAll(LoadFollow(), LoadConfig());
    });

    private async Task ChangeFollow(string failure, Func<Task> body)
    {
        if (FollowBusy) return;
        (FollowBusy, FollowError) = (true, null);
        Raise();
        FollowError = await Wrong(failure, body);
        FollowBusy = false;
        if (FollowError is not null) await LoadFollow();
        Raise();
    }

    private static async Task<string?> Wrong(string failure, Func<Task> body)
    {
        try
        {
            await body();
            return null;
        }
        catch (Exception e) when (e is RpcException or JsonException or IOException)
        {
            return L.F("WithDetail", failure, ReasonText.Whole(e));
        }
    }
}
