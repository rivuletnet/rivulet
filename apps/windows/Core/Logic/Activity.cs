using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>Something that holds now: what needs the user, or what explains how things are.</summary>
public sealed record ActivityItem
{
    public required string Key { get; init; }
    public required string Text { get; init; }
    public string? Detail { get; init; }
    public ulong? SinceMs { get; init; }
    public NoticeTone Tone { get; init; }
    public bool Quiet { get; init; }
    /// <summary>Only an agent change offers Undo or View.</summary>
    public bool? Undoable { get; init; }
    /// <summary>What it is about, when the kernel says so.</summary>
    public ConclusionObject? About { get; init; }
    /// <summary>The node its words name, when it is about the group that node is chosen in.</summary>
    public string? Node { get; init; }
    /// <summary>The subscription it is about is the provider the whole configuration follows.</summary>
    public bool Managed { get; init; }
    public IReadOnlyList<ConclusionButton> Buttons { get; init; } = [];
    /// <summary>The page to sign in at.</summary>
    public string? Url { get; init; }
    /// <summary>What it would be notified as, for one that is about no object.</summary>
    public NoticeTopic? Topic { get; init; }
    /// <summary>The paired device that looks at this one, or did a moment ago.</summary>
    public string? Viewer { get; init; }
    /// <summary>The change of a paired device it tells of.</summary>
    public ulong? Change { get; init; }
}

/// <summary>Something that happened within the last hour, ended or not.</summary>
public sealed record ActivityEvent(ulong AtMs, ulong? EndedMs, string Text, string? Ending)
{
    /// <summary>The configuration that a change of the file became.</summary>
    public ulong? Wrote { get; init; }
    /// <summary>It is this app's last change, and nothing changed since.</summary>
    public bool Undoable { get; init; }
    /// <summary>The temporary change it added.</summary>
    public ulong? Overlay { get; init; }
    /// <summary>What stands below its words.</summary>
    public string? Detail { get; init; }
    /// <summary>Where a click on it leads.</summary>
    public ActivityPlace Place { get; init; } = ActivityPlace.Logs;
}

/// <summary>What the clock in the title bar opens: what waits for the user, and the last hour, with what agents changed in it.</summary>
public sealed record Activity(IReadOnlyList<ActivityItem> Pending, IReadOnlyList<ActivityItem> Current, IReadOnlyList<ActivityEvent> Recent)
{
    public const ulong WindowMs = 60 * Traffic.MinuteMs;

    public IReadOnlyList<AgentChange> Changes { get; init; } = [];

    /// <param name="history">The generations the kernel keeps, oldest first.</param>
    /// <param name="role">What an outbound is, as far as it is known.</param>
    public static Activity Of(IReadOnlyList<Conclusion> conclusions, IReadOnlyList<AttentionItem> held, IReadOnlyList<TimelineEntry> timeline,
        CaptureLook? capture, string? network, Func<string, string?> names, ulong now, IReadOnlyList<HistoryEntry>? history = null, Func<string, Role?>? role = null)
    {
        var pending = new List<ActivityItem>();
        var current = new List<ActivityItem>();
        var seen = new HashSet<string>();
        var holding = new HashSet<string>();
        bool captureHeld = held.Any(h => h is AttentionItem.CaptureExternal);
        foreach (var line in HomeConclusions.Lines(conclusions, network, names))
        {
            var c = line.Conclusion;
            bool card = line.Place == HomePlace.Card;
            if (c.Level == ConclusionLevel.Handled) continue;
            // The timeline uses the conclusion key. The live stream omits the object kind.
            holding.Add(c.Key);
            string key = c.Kind == ConclusionKind.CaptivePortal ? "captive_portal:direct" : c.Kind.Name() + ":" + c.Object.Name;
            if (!seen.Add(key)) continue;
            captureHeld |= c.Kind == ConclusionKind.CaptureExternal;
            (card ? pending : current).Add(new()
            {
                Key = key, Tone = HomeNotices.Tone(c.Kind), Quiet = c.Quiet == true, Text = line.Text, Detail = line.Detail, SinceMs = c.SinceMs, About = c.Object, Managed = IsManaged(c.Args), Buttons = c.Buttons ?? [], Url = c.Args?.GetValueOrDefault("login_url") ?? c.Args?.GetValueOrDefault("portal"), Change = ChangeOf(c.Args),
            });
        }
        // The items come as events, ahead of the next reading of the conclusions.
        foreach (var item in held)
        {
            if (!seen.Add(item.Key)) continue;
            if (item.ConclusionLevel is not (ConclusionLevel.NeedsYou or ConclusionLevel.TellsWhy) && item is not AttentionItem.DeviceViewing) continue;
            // Somebody looking waits for nothing.
            (item.ConclusionLevel == ConclusionLevel.NeedsYou ? pending : current).Add(Listed(item, names));
        }
        if (capture is { Matches: false } && !captureHeld)
        {
            string which = CaptureLook.Label(!capture.SystemProxy.Matches, !capture.Tun.Matches);
            pending.Add(new() { Key = "capture", Topic = NoticeTopic.Capture, Text = $"{which} {capture.Tag ?? L.Get("Mismatch")}", Detail = capture.Reason, Buttons = [ConclusionButton.RestoreCapture] });
        }
        return new(pending, current, Happened(timeline, holding, network, names, now, history ?? [], role ?? (_ => null)));
    }

    /// <summary>An item where it has two lines: of a device that looks, what it does and which one it is.</summary>
    private static ActivityItem Listed(AttentionItem item, Func<string, string?> names)
    {
        var said = Item(item, names);
        if (item is not AttentionItem.DeviceViewing { Data: var v }) return said;
        return said with
        {
            Text = Words.Text(TextTable.Message, v.LookedMs is null ? "link_viewing_here" : "link_viewing_here/lately"),
            Detail = v.Viewer is { } viewer ? Words.Text(TextTable.Message, "link_viewing_by", new Dictionary<string, string> { ["name"] = v.Name, ["viewer"] = viewer }) : v.Name,
        };
    }

    /// <summary>What the kernel holds against the user's attention, in one line of words and its figures; of a device that looks the line is all.</summary>
    public static ActivityItem Item(AttentionItem item, Func<string, string?> names)
    {
        var (kind, text, args) = ConclusionText.Flatten(JsonSerializer.SerializeToElement(item, Wire.Options));
        return new()
        {
            Quiet = item.Quiet == true,
            Tone = item.Level switch { AttentionLevel.Connectivity => NoticeTone.Problem, AttentionLevel.NeedsAction => NoticeTone.Action, _ => NoticeTone.Watch },
            Key = item.Key, Text = ConclusionText.Headline(kind, text, args, names), Detail = item is AttentionItem.DeviceViewing ? null : ConclusionText.Detail(kind, text, args, names), SinceMs = item.SinceMs,
            About = About(args), Node = args.GetValueOrDefault("outbound"), Topic = NoticeTopics.Of(item), Managed = IsManaged(args), Buttons = item.Buttons ?? [], Url = args.GetValueOrDefault("login_url") ?? args.GetValueOrDefault("portal"),
            Viewer = (item as AttentionItem.DeviceViewing)?.Data.Device, Change = ChangeOf(args),
        };
    }

    private static ulong? ChangeOf(IReadOnlyDictionary<string, string>? args) => ulong.TryParse(args?.GetValueOrDefault("change"), out ulong id) ? id : null;

    private static bool IsManaged(IReadOnlyDictionary<string, string>? args) => args?.GetValueOrDefault("managed") == "true";

    private static ConclusionObject? About(IReadOnlyDictionary<string, string> args)
    {
        foreach (var (name, kind) in new[]
        {
            ("group", ConclusionObjectKind.Group), ("outbound", ConclusionObjectKind.Node), ("rule_set", ConclusionObjectKind.RuleSet), ("subscription", ConclusionObjectKind.Subscription),
            ("endpoint", ConclusionObjectKind.Endpoint), ("service", ConclusionObjectKind.Site), ("network", ConclusionObjectKind.Network),
        })
            if (args.GetValueOrDefault(name) is { Length: > 0 } value) return new() { Kind = kind, Name = value };
        return null;
    }

    /// <summary>The last hour's events, newest first; a conclusion once, and one that still holds not at all.</summary>
    private static List<ActivityEvent> Happened(IReadOnlyList<TimelineEntry> timeline, HashSet<string> holding, string? network, Func<string, string?> names, ulong now, IReadOnlyList<HistoryEntry> history, Func<string, Role?> role)
    {
        var o = new List<ActivityEvent>();
        var seen = new HashSet<(string, ulong)>();
        foreach (var e in timeline.OrderByDescending(e => e.EndedMs ?? e.AtMs))
        {
            ulong at = e.EndedMs ?? e.AtMs;
            if (at + WindowMs < now || at > now || e.Level is null or ConclusionLevel.RecordOnly) continue;
            if (network is not null && e.NetworkId is { } other && other != network) continue;
            (string Key, ConclusionKind Kind, string Text, IReadOnlyDictionary<string, string>? Args, ConclusionAction? Action, ulong Since)? about = e.Event switch
            {
                Event.ConclusionStarted { Data: var c } => (c.Key, c.Kind, c.Text, c.Args, c.Action, c.SinceMs),
                Event.ConclusionUpdated { Data: var c } => (c.Key, c.Kind, c.Text, c.Args, c.Action, c.SinceMs),
                Event.ConclusionEnded { Data: var c } => (c.Key, c.Kind, c.Text, c.Args, c.Action, c.SinceMs),
                _ => null,
            };
            if (about is not { } c0)
            {
                // A temporary change and a switch have events of their own that say what they are for.
                if (e.Event is Event.ConfigApplied { Data.Source: HistorySource.OverlayAdded or HistorySource.OverlayRemoved or HistorySource.OverlayExpired or HistorySource.ProfileSwitch }) continue;
                if (LogWords.Render(e.Event)?.Named(names) is not { } said) continue;
                (string words, string? detail) = e.Event is Event.ConfigApplied && VersionAim.Of(e)?.In(history) is { } entry && ConfigText.Says(entry) ? ConfigText.Version(entry) : (said.Text, null);
                o.Add(new(e.AtMs, null, words, null)
                {
                    Detail = detail, Place = ActivityPlace.Of(e, role),
                    Wrote = e.Event is Event.ConfigApplied { Data: { Source: HistorySource.Write or HistorySource.Takeover, Generation: var made } } ? made : null,
                    Overlay = e.Event is Event.OverlayAdded { Data.Id: var id } ? id : null,
                });
                continue;
            }
            if (e.EndedMs is null && (e.Level == ConclusionLevel.NeedsYou || holding.Contains(c0.Key)) || !seen.Add((c0.Key, c0.Since))) continue;
            string text = ConclusionText.Headline(c0.Kind.Name(), c0.Text, c0.Args, names);
            if (e.Level == ConclusionLevel.Handled) text = ConclusionText.Handled(text, c0.Action);
            o.Add(new(c0.Since, e.EndedMs, text, e.EndedMs is null ? null : e.Ended is { } end ? Words.Text(TextTable.ConclusionEnd, end.Name()) : L.Get("Ended")) { Place = ActivityPlace.Of(e, role) });
        }
        return o;
    }
}
