using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// Turns what the kernel raises into notifications. What needs the user has a sound, what only
/// informs has none. An item is shown once, when it is raised,
/// is not quiet and its topic is on; a newer reading takes its place without showing again, and
/// it goes when the item ends. On connecting, the kernel's list is the truth: what it no longer
/// holds goes, and an item not shown yet is shown only when it began within the last minute, as
/// a short gap leaves it; older ones wait behind the mark. What an agent changed is told once
/// too, and again when it goes on after a minute.
/// </summary>
public sealed class Notifier
{
    /// <summary>How recently an item not shown yet began for the list on connecting to show it.</summary>
    private const ulong CatchUpMs = Traffic.MinuteMs;
    private const string Gone = "disconnected";

    private readonly KernelStore _store;
    private readonly Func<NoticeTopic, bool> _allows;
    private readonly Action<PostedNotice> _post;
    private readonly Action<string> _withdraw;
    private readonly Dictionary<string, ulong> _shown = [];
    /// <summary>When the last change was made that an agent's notification holds, and when the one that made it show was.</summary>
    private readonly Dictionary<string, (ulong Held, ulong Told)> _agents = [];
    private readonly Dictionary<string, (ulong At, int Count, double Bytes, string Sender)> _files = [];
    private bool _open;
    private bool _saidGone;
    /// <summary>Why the last try to reach the kernel came to nothing.</summary>
    private string _why = "";
    private int _outage;
    private int _reminding;

    /// <summary>How long the kernel must be gone before it is said: its restart is not worth it.</summary>
    public TimeSpan Grace { get; init; } = TimeSpan.FromSeconds(10);

    /// <summary>What the user is already at, which is not told: a login just asked for.</summary>
    public Func<AttentionItem, bool> Known { get; init; } = _ => false;

    /// <summary>The main window can present live notices. File notifications have their own actions.</summary>
    public Func<bool> ToldInApp { get; init; } = () => false;

    /// <summary>What Windows tells of when nothing of Rivulet runs.</summary>
    public Reminders? Reminders { get; init; }

    public Notifier(KernelStore store, Func<NoticeTopic, bool> allows, Action<PostedNotice> post, Action<string> withdraw, TaildropModel? files = null)
    {
        (_store, _allows, _post, _withdraw, _open) = (store, allows, post, withdraw, store.Status.IsOpen);
        if (files is null) store.Want("notifications", EventKind.TaildropReceived);
        else
        {
            files.Arrived += item => Received(item);
            files.Taken += name =>
            {
                string id = "taildrop-" + name;
                if (!_files.ContainsKey(id)) return;
                var waiting = files.Files.Where(a => a.Waiting && a.File.Name == name).ToList();
                if (waiting.Count == 0) ClearFiles(id);
                else Received(waiting[0], waiting);
            };
        }
        store.Received += notice =>
        {
            if (notice is Notice.AttentionRaised { Data: var item }) Raise(item);
            else if (notice is Notice.AttentionUpdated { Data: var newer }) Update(newer);
            else if (notice is Notice.AttentionResolved { Data: var gone } && _shown.Remove(gone.Key)) _withdraw(gone.Key);
            else if (files is null && notice is Notice.TaildropReceived { Data: var file })
                Received(new(new() { Name = file.Name, Filename = file.Filename, ReceivedMs = Clock.Now, Size = file.Size }, file.From));
            else if (notice is Notice.ProfileChanged)
            {
                foreach (string id in _files.Keys.ToList()) ClearFiles(id);
            }
            else if (notice is Notice.AgentChanges { Data: var changes }) Agents(changes);
            else if (notice is Notice.ConfigApplied or Notice.SubscriptionUpdated) _ = Remind();
        };
        store.Reopened += () =>
        {
            var held = store.Attention.ToDictionary(a => a.Key, a => a.SinceMs);
            foreach (string key in _shown.Where(s => held.GetValueOrDefault(s.Key) != s.Value).Select(s => s.Key).ToList())
            {
                _shown.Remove(key);
                _withdraw(key);
            }
            foreach (var item in store.Attention)
            {
                if (_shown.ContainsKey(item.Key)) Update(item);
                else if (item.SinceMs + CatchUpMs >= Clock.Now) Raise(item);
            }
            Agents(store.AgentChanges);
            _ = Remind();
        };
        store.Changed += Follow;
    }

    /// <summary>Tells of a newer version that is here, once, unless the user learned of it in the app; it goes when that is over.</summary>
    public void Follow(SoftwareUpdate update)
    {
        const string id = "update";
        bool posted = false;
        update.Changed += Look;
        Look();

        void Look()
        {
            if (!update.IsNews)
            {
                if (posted) _withdraw(id);
                posted = false;
            }
            else if (update.IsUnsaid && _allows(NoticeTopic.Update) && !ToldInApp())
            {
                posted = true;
                update.Notified();
                _post(new(id, NoticeTopics.Title(NoticeTopic.Update), UpdateLook.New(update.Release!.Version), false, new(Update: true), Passive: true));
            }
        }
    }

    private void Raise(AttentionItem item)
    {
        if (!NoticeTopics.Notifies(item, out var topic) || !_allows(topic) || Known(item) || _shown.GetValueOrDefault(item.Key) == item.SinceMs) return;
        _shown[item.Key] = item.SinceMs;
        if (Reminders?.Told(item, Clock.Now) == true) Update(item);
        else if (!ToldInApp()) _post(Say(item, _store.NetworkName));
    }

    private void Update(AttentionItem item)
    {
        if (_shown.GetValueOrDefault(item.Key) == item.SinceMs) _post(Say(item, _store.NetworkName) with { Sound = false, News = false });
    }

    /// <summary>Has Windows tell of the expiries ahead, as the kernel knows them now.</summary>
    public async Task Remind()
    {
        if (Reminders is not { } reminders) return;
        int asked = ++_reminding;
        IReadOnlyList<Reminder> ahead;
        try
        {
            var followed = _store.Connection.Call(Methods.ManagedStatus);
            var list = _store.Connection.Call(Methods.SubscriptionList);
            await Task.WhenAll(followed, list);
            ahead = _allows(NoticeTopic.Subscriptions) ? Rivulet.Reminders.Of(await list, await followed, Clock.Now) : [];
        }
        catch (Exception e) when (e is RpcException or System.Text.Json.JsonException or IOException)
        {
            // What Windows has stays.
            return;
        }
        if (asked != _reminding) return;
        reminders.Plan(ahead, Clock.Now);
        if (Rivulet.Reminders.Again(ahead, Clock.Now) is { } wait) _ = Again(wait, asked);
    }

    private async Task Again(TimeSpan wait, int asked)
    {
        await Task.Delay(wait);
        if (asked == _reminding) await Remind();
    }

    /// <summary>A run of files at one endpoint updates a single notification. The endpoint is safe to open even if the file moved.</summary>
    private void Received(TaildropArrival item, IReadOnlyList<TaildropArrival>? remaining = null)
    {
        if (!_allows(NoticeTopic.Taildrop)) return;
        ulong now = Clock.Now;
        var file = item.File;
        bool saved = item.Path is not null;
        string id = (saved ? "taildrop:saved-" : item.Direct ? "taildrop:direct-" : "taildrop-") + file.Name;
        string sender = item.From.Split('.', 2)[0];
        bool again = _files.TryGetValue(id, out var last) && now < last.At + Traffic.MinuteMs;
        if (!again) last = (now, 0, 0, sender);
        if (last.Sender != sender) sender = "";
        int count = last.Count + 1;
        double bytes = last.Bytes + file.Size;
        if (remaining is not null)
        {
            // Keep the button on a file still waiting, without bringing back a banner.
            again = true;
            count = remaining.Count;
            bytes = remaining.Sum(a => (double)a.File.Size);
            sender = remaining.All(a => a.From == item.From) ? item.From.Split('.', 2)[0] : "";
        }
        _files[id] = (now, count, bytes, sender);
        string from = sender.Length > 0 ? L.F("FromSender", sender) : "";
        string files = count == 1 ? L.Get("FileReceived") : L.Count("FileCount", count);
        string names = count == 1 ? item.Title : L.F("AndMore", item.Title);
        var endpoint = new ConclusionObject { Kind = ConclusionObjectKind.Endpoint, Name = file.Name };
        _post(new(id, L.F("ReceivedFiles", from, files), $"{names} · {Format.Bytes(bytes)}", false, new(endpoint, Taildrop: item.Id, Saved: saved), !again));
    }

    public void FilesAllowed()
    {
        if (!_allows(NoticeTopic.Taildrop))
            foreach (string id in _files.Keys.ToList()) ClearFiles(id);
    }

    private void ClearFiles(string id)
    {
        if (_files.Remove(id)) _withdraw(id);
    }

    private void Agents(IReadOnlyList<AgentChange> list)
    {
        foreach (string gone in _agents.Keys.Except(list.Select(Id)).ToList())
        {
            _agents.Remove(gone);
            _withdraw(gone);
        }
        foreach (var c in list)
        {
            bool known = _agents.TryGetValue(Id(c), out var last);
            if (known ? c.AtMs == last.Held : c.AtMs + CatchUpMs < Clock.Now) continue;
            if (ToldInApp())
            {
                _agents[Id(c)] = (c.AtMs, last.Told);
                continue;
            }
            bool news = !known || c.AtMs >= last.Told + CatchUpMs;
            _agents[Id(c)] = (c.AtMs, news ? c.AtMs : last.Told);
            _post(Say(c, news));
        }
    }

    /// <summary>An item as a notification.</summary>
    public static PostedNotice Say(AttentionItem item, Func<string, string?> networks)
    {
        var words = Activity.Item(item, networks);
        return new(item.Key, words.Text, words.Detail ?? "", item.ConclusionLevel == ConclusionLevel.NeedsYou, NoticeAim.Of(words),
            Passive: item.Level is AttentionLevel.HeadsUp or AttentionLevel.Notice);
    }

    // The numbers begin again with the kernel.
    private static string Id(AgentChange c) => $"agent:{c.Id}:{c.SinceMs}";

    private static PostedNotice Say(AgentChange c, bool news) => new(Id(c), AgentText.Title(c), AgentText.Detail(c) ?? "", false, NoticeAim.Of(c), news);

    /// <summary>What to say when the app is left while traffic still goes through the proxy; null when none does.</summary>
    public static PostedNotice? StillRunning(KernelStore store) =>
        store.State == RunState.Running && store.Capture is { Actual: { SystemProxy: true } or { Tun: true } }
            ? new("running", Words.Text(TextTable.Message, "still_running"), "", false, new(Stop: true)) : null;

    /// <summary>All a recording has to tell, for a picture.</summary>
    public static IEnumerable<PostedNotice> Sample(KernelStore store) =>
        store.Attention.Select(a => Say(a, store.NetworkName)).Concat(store.AgentChanges.Select(c => Say(c, true)));

    private void Follow()
    {
        bool open = _store.Status.IsOpen;
        if (_store.Status is ConnectionStatus.Retrying { Reason: var why }) _why = why;
        if (open == _open) return;
        _open = open;
        _saidGone = false;
        if (!open)
        {
            Wait();
            return;
        }
        _outage++;
        _withdraw(Gone);
    }

    /// <summary>The computer slept: a kernel that was gone has as long again to come back.</summary>
    public void Woke()
    {
        if (!_open && !_saidGone) Wait();
    }

    private async void Wait()
    {
        int outage = ++_outage;
        await Task.Delay(Grace);
        if (outage != _outage || !_allows(NoticeTopic.Disconnect)) return;
        _saidGone = true;
        _post(new(Gone, NoticeTopics.Title(NoticeTopic.Disconnect), _why, true, new()));
    }
}
