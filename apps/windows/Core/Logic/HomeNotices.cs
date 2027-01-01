using Rivulet.Control;

namespace Rivulet;

/// <summary>Most urgent first, retaining the kernel's order within each kind.</summary>
public enum NoticeTone { Problem, Action, Watch, Done }

/// <summary>Which of the things that still hold should also float over the page, once per occurrence.</summary>
public sealed class NoticeArrivals
{
    private readonly Dictionary<string, ulong> _known = [];

    public IEnumerable<string> Take(IEnumerable<ActivityItem> items, ulong now, bool showing)
    {
        foreach (var item in items)
        {
            if (item.Topic == NoticeTopic.Update)
            {
                // Unlike a kernel event, an update waits for a window in front.
                if (showing && !item.Quiet && _known.TryAdd(item.Key, now)) yield return item.Key;
                continue;
            }
            // The live event and the report may date the same occurrence differently.
            if (item.SinceMs is not { } since || since <= _known.GetValueOrDefault(item.Key)) continue;
            _known[item.Key] = since;
            if (showing && !item.Quiet && (since >= now || now - since <= Traffic.MinuteMs)) yield return item.Key;
        }
    }
}

public static class HomeNotices
{
    public static NoticeTone Tone(ConclusionKind kind) => kind switch
    {
        ConclusionKind.NodeDown or ConclusionKind.GroupDown or ConclusionKind.CaptureExternal or ConclusionKind.CaptivePortal
            or ConclusionKind.SubscriptionExpired or ConclusionKind.SubscriptionUsedUp => NoticeTone.Problem,
        ConclusionKind.RuleSetEmpty or ConclusionKind.TailscaleNeedsLogin or ConclusionKind.TailscaleNeedsApproval
            or ConclusionKind.ManagedFailed or ConclusionKind.SubscriptionExpiring => NoticeTone.Action,
        _ => NoticeTone.Watch,
    };

    public static List<ActivityItem> Of(Activity activity, ManagedStatus? provider, SoftwareUpdate update)
    {
        List<ActivityItem> items = [.. activity.Pending, .. activity.Current];
        if (provider is { Pending: not null })
            items.Add(new() { Key = "managed", Tone = NoticeTone.Watch, Managed = true, Text = provider.Called, Detail = L.Get("WaitingForFirstDownload") });
        foreach (var change in activity.Changes)
            items.Add(new()
            {
                Key = $"agent:{change.Id}", SinceMs = change.AtMs, Tone = NoticeTone.Done, Change = change.Id, Undoable = change.Undoable,
                Text = AgentText.Title(change), Detail = AgentText.Detail(change),
            });
        if (update.Release is { } release)
            items.Add(new() { Key = $"update:{release.Version}", Tone = NoticeTone.Done, Topic = NoticeTopic.Update, Text = UpdateLook.New(release.Version), Quiet = !update.IsNews });
        return [.. items.OrderBy(item => item.Tone)];
    }
}
