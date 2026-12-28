using Rivulet.Control;

namespace Rivulet;

/// <summary>A notification Windows shows by itself at a time, whether the app or the kernel runs then.</summary>
public sealed record Reminder(PostedNotice Notice, ulong AtMs, ulong ExpireMs);

/// <summary>When a reminder comes, and the expiry it is about.</summary>
public sealed record ReminderTime(ulong AtMs, ulong ExpireMs);

/// <summary>
/// The expiry of node subscriptions and of the provider the configuration follows, of which Windows tells when nothing of Rivulet runs. Each is
/// told twice, when it is near and when it has passed, under the key and in the words of the
/// kernel's item for the same moment, which takes its place while the app runs. How long ahead is
/// the kernel's.
/// </summary>
/// <param name="kept">What was scheduled, by the notification, as the app remembers it.</param>
/// <param name="changed">Schedules these in place of what was, and keeps the rest.</param>
public sealed class Reminders(Dictionary<string, ReminderTime> kept, Action<IReadOnlyList<Reminder>> changed)
{
    /// <summary>How long one that came is remembered.</summary>
    private const ulong KeptMs = 366 * 86_400_000UL;
    /// <summary>The first second of the year 10000, which no date of this side can hold.</summary>
    private const ulong NoDate = 253_402_300_800;

    /// <summary>Whether what Windows has is from this run. Before, it may have lost them while the app remembers: removing the app takes them away and can leave the rest.</summary>
    private bool _scheduled;

    /// <summary>Whether a reminder told of the expiry the item is about; the user may have cleared it since.</summary>
    public bool Told(AttentionItem item, ulong now) =>
        (item switch { AttentionItem.SubscriptionExpiring s => s.Data, AttentionItem.SubscriptionExpired s => s.Data, _ => null }) is { } expiry
        && kept.TryGetValue(item.Key, out var at) && at.ExpireMs == expiry.ExpireMs && at.AtMs <= now;

    /// <summary>Has these told of, and no others from now on.</summary>
    public void Plan(IReadOnlyList<Reminder> ahead, ulong now)
    {
        var next = kept.Where(k => k.Value.AtMs <= now && k.Value.AtMs + KeptMs > now).ToDictionary();
        foreach (var r in ahead) next[r.Notice.Id] = new(r.AtMs, r.ExpireMs);
        if (_scheduled && next.Count == kept.Count && next.All(n => kept.GetValueOrDefault(n.Key) == n.Value)) return;
        _scheduled = true;
        kept.Clear();
        foreach (var (id, at) in next) kept[id] = at;
        changed(ahead);
    }

    /// <summary>What is ahead of the subscriptions: that one is near its end, unless it is already and the kernel has told so, and that it has passed.</summary>
    /// <param name="followed">The provider the whole configuration follows. The kernel tells of a subscription rather than of a provider of its name.</param>
    public static IReadOnlyList<Reminder> Of(IReadOnlyCollection<SubscriptionStatus> subscriptions, ManagedStatus? followed, ulong now)
    {
        var ends = subscriptions.Select(s => (s.Name, s.Userinfo?.Expire, s.ExpiringMs, Managed: false)).ToList();
        if (followed is { Name: { } called } && ends.All(e => e.Name != called)) ends.Add((called, followed.Userinfo?.Expire, followed.ExpiringMs, true));
        var all = new List<Reminder>();
        foreach (var (name, expire, near, managed) in ends)
        {
            if (expire is not ({ } seconds and > 0 and < NoDate) || seconds * 1000 is var end && end <= now) continue;
            var expiry = new AttentionSubscriptionExpiry { ExpireMs = end, Subscription = name, Managed = managed ? true : null };
            if (near is { } ahead && ahead < end && end - ahead > now)
                all.Add(At(end - ahead, new AttentionItem.SubscriptionExpiring
                {
                    Data = expiry, Key = $"subscription_expiring:{name}", Text = "conclusion.subscription_expiring", Level = AttentionLevel.NeedsAction, ConclusionLevel = ConclusionLevel.NeedsYou, SinceMs = end - ahead, UpdatedMs = end - ahead,
                }));
            all.Add(At(end, new AttentionItem.SubscriptionExpired
            {
                Data = expiry, Key = $"subscription_expired:{name}", Text = "conclusion.subscription_expired", Level = AttentionLevel.Connectivity, ConclusionLevel = ConclusionLevel.NeedsYou, SinceMs = end, UpdatedMs = end,
            }));

            Reminder At(ulong at, AttentionItem item) => new(Notifier.Say(item, _ => null), at, end);
        }
        return all;
    }

    /// <summary>How long until the kernel is asked again, just before the next of them comes and once a day at least: one renewed since brings no event. Null with none ahead.</summary>
    public static TimeSpan? Again(IReadOnlyList<Reminder> ahead, ulong now) =>
        ahead.Select(r => r.AtMs).Where(at => at > now + 60_000).DefaultIfEmpty().Min() is > 0 and var next ? TimeSpan.FromMilliseconds(Math.Min(next - now - 30_000, 86_400_000)) : null;
}
