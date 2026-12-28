using System.Text.Json;
using System.Text.Json.Serialization;
using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// The groups of notifications the settings turn on and off, by the level the kernel gives:
/// what needs the user by kind, what only tells why under one switch, and losing the kernel.
/// </summary>
public enum NoticeTopic { Nodes, Network, Capture, Subscriptions, RuleSets, Tailscale, TellsWhy, Devices, Update, Disconnect }

public static class NoticeTopics
{
    public static readonly IReadOnlyList<NoticeTopic> NeedsYou =
        [NoticeTopic.Nodes, NoticeTopic.Network, NoticeTopic.Capture, NoticeTopic.Subscriptions, NoticeTopic.RuleSets, NoticeTopic.Tailscale];

    /// <summary>The messages, which are not conclusions.</summary>
    public static readonly IReadOnlyList<NoticeTopic> Messages = [NoticeTopic.Devices, NoticeTopic.Update, NoticeTopic.Disconnect];

    /// <summary>Whether its switch is on before the user touches it.</summary>
    public static bool OnAtFirst(NoticeTopic topic) => topic != NoticeTopic.TellsWhy;

    public static string Title(NoticeTopic topic) => topic switch
    {
        NoticeTopic.Nodes => "节点和组",
        NoticeTopic.Network => Words.Kind(ConclusionObjectKind.Network),
        NoticeTopic.Capture => "接管",
        NoticeTopic.Subscriptions => Words.Subscription,
        NoticeTopic.RuleSets => Words.RuleSet,
        NoticeTopic.Tailscale => "Tailscale",
        NoticeTopic.TellsWhy => Words.Level(ConclusionLevel.TellsWhy),
        NoticeTopic.Devices => "有设备在查看",
        NoticeTopic.Update => Words.Text(TextTable.Message, "update.title"),
        _ => "Rivulet 已断开",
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
public sealed record PostedNotice(string Id, string Title, string Body, bool Sound, NoticeAim Aim, bool News = true);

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
public sealed record NoticeAim(ConclusionObject? About = null, ConclusionButton? Button = null, string? Url = null, ulong? Change = null, bool Undo = false, bool Stop = false, bool Managed = false, string? Viewer = null, bool Update = false)
{
    /// <summary>The buttons that do something; the others open what a click on the notification opens anyway.</summary>
    private static readonly ConclusionButton[] Doing = [ConclusionButton.Login, ConclusionButton.TemporaryDirect, ConclusionButton.RestoreCapture, ConclusionButton.RetryManaged];

    public static NoticeAim Of(ActivityItem item)
    {
        var button = item.Buttons.FirstOrDefault(Doing.Contains);
        return new(item.About, button == default ? null : button, item.Url, Change: item.Change, Managed: item.Managed, Viewer: item.Viewer);
    }

    public static NoticeAim Of(AgentChange c) => new(Change: c.Id, Undo: c.Undoable);

    /// <summary>Does not let a device look at this one any more.</summary>
    public static string EndViewing => Words.Text(TextTable.Message, "link_disallow");

    /// <summary>The words on its button, when it has one.</summary>
    [JsonIgnore]
    public string? Label => Undo ? "撤销" : Stop ? "停止" : Viewer is not null ? EndViewing : Button is { } b ? Words.Button(b) : null;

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
