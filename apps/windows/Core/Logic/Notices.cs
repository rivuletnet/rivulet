using System.Text.Json;
using System.Text.Json.Serialization;
using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// The groups of notifications the settings turn on and off, by the level the kernel gives:
/// what needs the user by kind, what only tells why under one switch, and losing the kernel.
/// </summary>
public enum NoticeTopic { Nodes, Network, Capture, Subscriptions, RuleSets, Tailscale, TellsWhy, Devices, Taildrop, Disconnect, Update }

public static class NoticeTopics
{
    public static readonly IReadOnlyList<NoticeTopic> NeedsYou =
        [NoticeTopic.Nodes, NoticeTopic.Network, NoticeTopic.Capture, NoticeTopic.Subscriptions, NoticeTopic.RuleSets, NoticeTopic.Tailscale];

    /// <summary>The messages, which are not conclusions.</summary>
    public static readonly IReadOnlyList<NoticeTopic> Messages = [NoticeTopic.Devices, NoticeTopic.Taildrop, NoticeTopic.Disconnect, NoticeTopic.Update];

    /// <summary>Whether its switch is on before the user touches it.</summary>
    public static bool OnAtFirst(NoticeTopic topic) => topic != NoticeTopic.TellsWhy;

    public static string Title(NoticeTopic topic) => topic switch
    {
        NoticeTopic.Nodes => L.Get("NodesAndGroups"),
        NoticeTopic.Network => Words.Kind(ConclusionObjectKind.Network),
        NoticeTopic.Capture => L.Get("TrafficCapture"),
        NoticeTopic.Subscriptions => Words.Subscription,
        NoticeTopic.RuleSets => Words.RuleSet,
        NoticeTopic.Tailscale => "Tailscale",
        NoticeTopic.TellsWhy => Words.Level(ConclusionLevel.TellsWhy),
        NoticeTopic.Devices => L.Get("DeviceViewingThisPC"),
        NoticeTopic.Taildrop => L.Get("FilesReceived"),
        NoticeTopic.Update => Words.Text(TextTable.Message, "update.title"),
        _ => L.Get("RivuletDisconnected"),
    };

    /// <summary>What the switch previews, without sending anything to Windows.</summary>
    public static string Example(NoticeTopic topic) => topic switch
    {
        NoticeTopic.Nodes => L.Get("NoNodesAvailableInTheAutomaticGroup"),
        NoticeTopic.Network => L.Get("ThisWiFiNetworkRequiresSignIn"),
        NoticeTopic.Capture => L.Get("AnotherAppChangedTheSystemProxy"),
        NoticeTopic.Subscriptions => L.Get("YourSubscriptionExpiresInDays"),
        NoticeTopic.RuleSets => L.Get("UsingCachedRuleSet"),
        NoticeTopic.Tailscale => L.Get("TailscaleSignInAgain"),
        NoticeTopic.TellsWhy => L.Get("ConnectionsAreSlowerMostlyDuringSetup"),
        NoticeTopic.Devices => L.Get("TheStudyPCIsViewingThisDevice"),
        NoticeTopic.Taildrop => L.Get("IPhoneSentAPhoto"),
        NoticeTopic.Disconnect => L.Get("CannotReachTheLocalRivuletCore"),
        NoticeTopic.Update => UpdateLook.New("0.7.0"),
        _ => throw new ArgumentOutOfRangeException(nameof(topic)),
    };

    /// <summary>Whether an item is worth a notification by itself: it was not told before, and it is no network that wants a login, whose page Windows opens itself.</summary>
    public static bool Notifies(AttentionItem item, out NoticeTopic topic)
    {
        topic = Of(item) ?? default;
        return item.Quiet != true && item is not AttentionItem.CaptivePortal && Of(item) is not null;
    }

    /// <summary>The group of an item; null for the levels never notified and kinds this app does not know.</summary>
    public static NoticeTopic? Of(AttentionItem item) => item is AttentionItem.DeviceViewing ? NoticeTopic.Devices : item.ConclusionLevel switch
    {
        ConclusionLevel.TellsWhy => NoticeTopic.TellsWhy,
        ConclusionLevel.NeedsYou => item switch
        {
            AttentionItem.NodeDown or AttentionItem.GroupDown or AttentionItem.NodeSlow => NoticeTopic.Nodes,
            AttentionItem.CaptivePortal or AttentionItem.LocalNetworkSlow or AttentionItem.LocalNetworkFailing or AttentionItem.DnsSlow or AttentionItem.DnsFailing or AttentionItem.ServiceDown or AttentionItem.FlowLimit or AttentionItem.StateNotSaved or AttentionItem.ChangeLeft => NoticeTopic.Network,
            AttentionItem.CaptureExternal => NoticeTopic.Capture,
            AttentionItem.SubscriptionExpiring or AttentionItem.SubscriptionExpired or AttentionItem.SubscriptionQuotaLow or AttentionItem.SubscriptionUsedUp or AttentionItem.ManagedFailed => NoticeTopic.Subscriptions,
            AttentionItem.RuleSetEmpty => NoticeTopic.RuleSets,
            AttentionItem.TailscaleNeedsLogin or AttentionItem.TailscaleNeedsApproval => NoticeTopic.Tailscale,
            _ => null,
        },
        _ => null,
    };
}

/// <summary>A notification as the app hands it to the system.</summary>
/// <param name="News">False for a newer reading of one that is already told: it takes its place in the list and does not show again.</param>
/// <param name="Passive">Even its first appearance goes straight to the notification list.</param>
public sealed record PostedNotice(string Id, string Title, string Body, bool Sound, NoticeAim Aim, bool News = true, bool Passive = false)
{
    public bool Banner => News && !Passive;
}

/// <summary>
/// What a click on a notification leads to, and what its button does. The notification carries
/// it, as it can outlive the app that told it.
/// </summary>
/// <param name="Change">The change of an agent or a paired device it tells of.</param>
/// <param name="Undo">The button puts that change back.</param>
/// <param name="Url">The page to sign in at.</param>
/// <param name="Stop">The button stops the proxy.</param>
/// <param name="Managed">It is about the provider the whole configuration follows.</param>
/// <param name="Viewer">The paired device that looks at this one; the button ends that.</param>
public sealed record NoticeAim(ConclusionObject? About = null, ConclusionButton? Button = null, string? Url = null, ulong? Change = null, bool Undo = false, bool Stop = false, bool Managed = false, string? Viewer = null, bool Update = false, string? Taildrop = null, bool Saved = false)
{
    public static NoticeAim Of(ActivityItem item)
    {
        // The first supported button is the main one. A device has its own button to stop access.
        var button = item.Buttons.FirstOrDefault(b => b switch
        {
            ConclusionButton.OpenGroup => item.About?.Kind is ConclusionObjectKind.Node or ConclusionObjectKind.Group,
            ConclusionButton.OpenRuleSet => item.About?.Kind == ConclusionObjectKind.RuleSet,
            ConclusionButton.OpenSubscription => item.Managed || item.About?.Kind == ConclusionObjectKind.Subscription,
            ConclusionButton.OpenChange => item.Change is not null,
            ConclusionButton.Login => item.Url is not null || item.About?.Kind == ConclusionObjectKind.Endpoint,
            ConclusionButton.TemporaryDirect or ConclusionButton.RestoreCapture or ConclusionButton.RetryManaged => true,
            _ => false,
        });
        return new(item.About, button == default ? null : button, item.Url, Change: item.Change, Managed: item.Managed, Viewer: item.Viewer);
    }

    public static NoticeAim Of(AgentChange c) => new(Change: c.Id, Undo: c.Undoable);

    /// <summary>Does not let a device look at this one any more.</summary>
    public static string EndViewing => Words.Text(TextTable.Message, "link_disallow");

    /// <summary>The words on its button, when it has one.</summary>
    [JsonIgnore]
    public string? Label => Taildrop is not null ? L.Get(Saved ? "ShowInFolder" : "TaildropView") : Undo ? L.Get("Undo") : Stop ? L.Get("Stop") : Viewer is not null ? EndViewing : Button is { } b ? Words.Button(b) : Change is not null ? L.Get("View") : null;

    /// <summary>A navigation button opens the same view as the notification itself.</summary>
    [JsonIgnore]
    public bool Opens => Taildrop is not null || !Undo && Change is not null || Button is ConclusionButton.OpenGroup or ConclusionButton.OpenRuleSet or ConclusionButton.OpenSubscription;

    /// <summary>Only a Tailscale login offers to open the endpoint removal dialog.</summary>
    [JsonIgnore]
    public string? Unwanted => Button == ConclusionButton.Login && About is { Kind: ConclusionObjectKind.Endpoint } ? About.Name : null;

    public string Write() => Wire.Write(this).GetRawText();

    /// <summary>What an earlier notification carried; one that leads nowhere when it does not read.</summary>
    public static NoticeAim Read(string? written)
    {
        try
        {
            return written is null ? new() : JsonSerializer.Deserialize<NoticeAim>(written, Wire.Options) ?? new();
        }
        catch (JsonException)
        {
            return new();
        }
    }
}
