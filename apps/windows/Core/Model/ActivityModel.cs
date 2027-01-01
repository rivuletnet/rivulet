using Rivulet.Control;

namespace Rivulet;

/// <summary>Keeps what the title bar's clock shows: read again while it is open, and when an item comes or goes.</summary>
public sealed class ActivityModel
{
    private readonly KernelStore _store;
    private IReadOnlyList<Conclusion> _conclusions = [];
    private IReadOnlyList<TimelineEntry> _timeline = [];
    private IReadOnlyList<HistoryEntry> _history = [];
    private IReadOnlyList<AttentionItem> _held = [];
    private ManagedStatus? _provider;
    public NoticeArrivals Arrivals { get; } = new();
    private ulong _seen;
    private int _asked;

    public event Action? Changed;

    /// <summary>The kernel was asked and answered.</summary>
    public bool Loaded { get; private set; }

    public ActivityModel(KernelStore store)
    {
        _store = store;
        store.Changed += () =>
        {
            // The conclusions behind the items changed with them.
            if (!ReferenceEquals(_held, store.Attention)) Load();
            _held = store.Attention;
            Changed?.Invoke();
        };
        store.Reopened += Load;
        store.Received += notice =>
        {
            if (notice is Notice.ManagedPending or Notice.ManagedFailed or Notice.ConfigApplied or Notice.ProfileChanged) Load();
        };
    }

    public async void Load()
    {
        int asked = ++_asked;
        var conclusions = _store.Try(Methods.ConclusionsList, new ConclusionsQuery());
        var timeline = _store.Try(Methods.InsightTimeline, new InsightTimelineQuery { SinceMs = Clock.Now - Activity.WindowMs });
        var history = _store.Try(Methods.ConfigHistory);
        var provider = _store.Try(Methods.ManagedStatus);
        await Task.WhenAll(conclusions, timeline, history, provider);
        // Asked again meanwhile: that answer is the newer one, whichever comes first.
        if (asked != _asked) return;
        _conclusions = await conclusions ?? _conclusions;
        _history = await history ?? _history;
        _provider = await provider;
        if (await timeline is { } read) (_timeline, Loaded) = (read.Entries, true);
        Changed?.Invoke();
    }

    /// <summary>Use the home page's periodic report too, without re-reading or formatting the timeline.</summary>
    public void Report(IReadOnlyList<Conclusion> conclusions)
    {
        _conclusions = conclusions;
        Changed?.Invoke();
    }

    public List<ActivityItem> Notices(SoftwareUpdate update)
    {
        if (!_store.Status.IsOpen) return [];
        var live = Activity.Of(_conclusions, _store.Attention, [], _store.CaptureLook, _store.Info?.Network?.Id, _store.NetworkName, Clock.Now);
        return HomeNotices.Of(live with { Changes = _store.AgentChanges }, _provider, update);
    }

    public Activity Now
    {
        get
        {
            if (!_store.Status.IsOpen) return new([], [], []);
            var now = Activity.Of(_conclusions, _store.Attention, _timeline, _store.CaptureLook, _store.Info?.Network?.Id, _store.NetworkName, Clock.Now, _history, new HomeInput { Roles = _store.Summary.Roles, Runtime = _store.Runtime }.RoleOf) with { Changes = _store.AgentChanges };
            ulong? written = EditDesk.CanTakeBack(_store, _store.Config) ? _store.Written?.Generation : null;
            return now with { Recent = [.. now.Recent.Select(e => e.Wrote is { } made && made == written || Standing(e) is not null ? e with { Undoable = true } : e)] };
        }
    }

    /// <summary>The temporary change an event added, while it holds.</summary>
    private Overlay? Standing(ActivityEvent e) => e.Overlay is { } id ? _store.Config?.Overlays.FirstOrDefault(o => o.Id == id) : null;

    /// <summary>Takes back this app's last change to the configuration, or a temporary one.</summary>
    public async Task TakeBack(ActivityEvent e)
    {
        if (e.Overlay is null) await _store.Perform(L.Get("UndoFailed"), () => new EditDesk(_store).TakeBack());
        else if (Standing(e) is { } overlay) await new Rerouting(_store).Undo(overlay);
        Load();
    }

    /// <summary>What an agent changed since the user last looked.</summary>
    public AgentChange? News => _store.AgentChanges.FirstOrDefault(c => c.AtMs > _seen);

    /// <summary>The user looks at the last hour now.</summary>
    public void Look()
    {
        if (News is null) return;
        _seen = _store.AgentChanges.Max(c => c.AtMs);
        Changed?.Invoke();
    }
}
