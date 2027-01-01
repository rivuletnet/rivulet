using Rivulet.Control;

namespace Rivulet;

public enum FlowScopeView { All, Active, Failed, Refused }

public enum FlowColumn { State, Icon, Source, Target, Protocol, Rule, Exit, Reason, DownRate, UpRate, Bytes, FirstByte, Length, Started }

/// <summary>The connections that share a source, a site or an exit.</summary>
/// <param name="Trouble">What marks it.</param>
public sealed record FlowGroup(LinkPoint Point, int Count, Troubled? Troubled = null, Trouble? Trouble = null);

/// <summary>Finished connections to look at, those of a problem.</summary>
public sealed record FlowEvidence(string Title, IReadOnlyList<FlowRow> Rows, bool Partial);

/// <summary>What the page shows of the connections, worked out once for all its parts.</summary>
/// <param name="Rows">The table's, in order.</param>
/// <param name="Groups">What the chosen axis tells apart, the busiest first and what the kernel does by itself last.</param>
/// <param name="Within">Every connection of the period and the network, whatever the list is narrowed to; the kernel's own only when they are chosen.</param>
/// <param name="Down">What the running ones move now, whichever state is shown.</param>
public sealed record FlowListing(IReadOnlyList<FlowRow> Rows, IReadOnlyList<FlowGroup> Groups, IReadOnlyList<FlowRow> Within, IReadOnlyDictionary<FlowScopeView, int> Counts, ulong Down, ulong Up)
{
    public int Count(FlowScopeView view) => Counts.GetValueOrDefault(view);
    /// <summary>How many there are when none of the groups is chosen.</summary>
    public int Ungrouped => Groups.Where(g => Whole || !g.Point.Key.IsOwn).Sum(g => g.Count);
    /// <summary>Whether the kernel's own are listed like any other.</summary>
    public bool Whole { get; init; }
    /// <summary>Whether one of those that failed did so in a listed problem: their count is red.</summary>
    public bool Alarms { get; init; }
}

/// <summary>
/// The running connections and those that ended or were refused lately. The list follows the
/// kernel's events; paused, it stays as it was while the record goes on behind it.
/// </summary>
public sealed class ConnectionsModel(KernelStore store)
{
    private const string Feed = "connections";
    /// <summary>The periods to list, in minutes. The last is as far back as the model keeps.</summary>
    public static readonly int[] Periods = [1, 5, 15];
    private const ulong WindowMs = 15 * Traffic.MinuteMs;
    /// <summary>The most finished connections it keeps.</summary>
    private const int MostFinished = 5000;
    /// <summary>A list sorted by rate changes its order this often at most: the figures move every second.</summary>
    public const ulong RestMs = 3000;
    /// <summary>The ended ones are read again this often, for those the kernel did not tell of.</summary>
    public const ulong EndsMs = 5000;
    /// <summary>What ended just before the last reading may have come too late for it.</summary>
    private const ulong LateMs = 2000;

    private readonly Dictionary<string, FlowRow> _rows = [];
    /// <summary>The running ones by the number the kernel's events name them with.</summary>
    private readonly Dictionary<ulong, string> _running = [];
    /// <summary>Refusals the kernel told of whose records are not read yet.</summary>
    private readonly List<ulong> _refused = [];
    private bool _readsRefused, _readsEnds;
    /// <summary>When the ended ones were read last.</summary>
    private ulong _endsReadMs;
    /// <summary>What each moves by, evened out over a few seconds.</summary>
    private readonly Dictionary<string, (double Down, double Up)> _speeds = [];
    private readonly Dictionary<LinkKey, string> _programs = [];
    private readonly Dictionary<FlowAxis, LinkPoint> _filters = [];
    private readonly List<FlowAxis> _chosen = [];
    private (IReadOnlyList<FlowRow> Rows, ulong AtMs)? _frozen;
    private (Dictionary<string, int> Places, object List, ulong AtMs)? _standing;
    private (FlowScopeView View, string Search, List<LinkPoint> Filters, FlowAxis Axis)? _before;
    private FlowEvidence? _evidence;
    private FlowListing? _listing;
    private IReadOnlyList<FlowRow>? _kept;
    private string _search = "";
    private FlowScopeView _view;
    private FlowAxis _axis;
    private FlowColumn _order = FlowColumn.Started;
    private bool _ascending, _everywhere;
    private int _minutes = 5, _read;

    /// <summary>Connections came, went or moved bytes, or others are asked for.</summary>
    public event Action? Changed;

    /// <summary>The test of a listed connection's target, by its key, or of what is searched for.</summary>
    public SiteTesting Test { get; } = new(store);
    public PastRules Rules { get; } = new(store);

    public bool Loaded { get; private set; }
    public string Search { get => _search; set => Set(ref _search, value); }
    public FlowScopeView View { get => _view; set => Set(ref _view, value); }
    public FlowAxis Axis { get => _axis; set => Set(ref _axis, value); }
    public FlowColumn Order => _order;
    public bool Ascending => _ascending;
    public int Minutes { get => _minutes; set => Set(ref _minutes, value); }
    /// <summary>Those of every network, not only of the one this device is on.</summary>
    public bool Everywhere { get => _everywhere; set => Set(ref _everywhere, value); }

    /// <summary>The network listed; null for every one.</summary>
    public string? Network => _everywhere ? null : store.Info?.Network?.Id;

    /// <summary>Someone points at the list, reads one of its connections or scrolled down it: its order stays.</summary>
    public bool Held { private get; set; }

    private void Set<T>(ref T field, T value)
    {
        if (Equals(field, value)) return;
        field = value;
        Raise();
    }

    private Troubles _troubles = Troubles.None;

    /// <summary>What marks those that failed. Who sets it shows the list again.</summary>
    public Troubles Troubles
    {
        get => _troubles;
        set => (_troubles, _listing) = (value, null);
    }

    private void Raise()
    {
        (_listing, _kept) = (null, null);
        Changed?.Invoke();
    }

    public void Sort(FlowColumn order, bool ascending)
    {
        (_order, _ascending, _standing) = (order, ascending, null);
        Raise();
    }

    // What it is narrowed to

    /// <summary>One of each kind at most, in the order they were chosen.</summary>
    public IReadOnlyList<LinkPoint> Filters => [.. _chosen.Select(a => _filters[a])];
    public bool IsChosen(LinkKey key) => _filters.GetValueOrDefault(key.Axis)?.Key == key;
    public LinkPoint? Chosen(FlowAxis axis) => _filters.GetValueOrDefault(axis);

    /// <summary>What was chosen last; the details under the list are of it.</summary>
    public LinkPoint? Subject => _chosen.Count > 0 && _evidence is null && _filters[_chosen[^1]] is { } last && last.Key != LinkKey.Refused ? last : null;

    /// <summary>Goes up when an app, a site or an outbound is chosen, the same one as before too: what is under the list is of that then, not of a connection read before.</summary>
    public int Choices { get; private set; }

    private void Choose(LinkPoint? point, FlowAxis axis)
    {
        Choices++;
        _chosen.Remove(axis);
        _filters.Remove(axis);
        if (point is null) return;
        _chosen.Add(axis);
        _filters[axis] = point;
    }

    /// <summary>Narrows the list to it, or no longer.</summary>
    public void Toggle(LinkPoint point)
    {
        Choose(IsChosen(point.Key) ? null : point, point.Axis);
        Raise();
    }

    public void Clear(FlowAxis axis)
    {
        if (!_filters.ContainsKey(axis)) return;
        Choose(null, axis);
        Raise();
    }

    /// <summary>Lists what is of all these and nothing else; the list on the left shows the last one's kind.</summary>
    public void Follow(IReadOnlyList<LinkPoint> points, FlowScopeView view = FlowScopeView.All)
    {
        Leave();
        (_view, _search, _frozen) = (view, "", null);
        foreach (var axis in _chosen.ToList()) Choose(null, axis);
        foreach (var point in points) Choose(point, point.Axis);
        if (points.Count > 0) _axis = points[^1].Axis;
        Raise();
    }

    public bool IsNarrowed => _chosen.Count > 0 || _view != FlowScopeView.All || _search.Trim().Length > 0;

    /// <summary>Records to look at instead of what goes on; null to go back to that, narrowed as it was.</summary>
    public FlowEvidence? Evidence
    {
        get => _evidence;
        set
        {
            if (ReferenceEquals(value, _evidence)) return;
            Leave();
            if (value is not null)
            {
                _before = (_view, _search, [.. Filters], _axis);
                (_view, _search, _axis, _evidence) = (FlowScopeView.All, "", FlowAxis.Site, value);
                foreach (var axis in _chosen.ToList()) Choose(null, axis);
            }
            Raise();
        }
    }

    private void Leave()
    {
        _evidence = null;
        if (_before is not { } before) return;
        _before = null;
        (_view, _search, _axis) = (before.View, before.Search, before.Axis);
        foreach (var axis in _chosen.ToList()) Choose(null, axis);
        foreach (var point in before.Filters) Choose(point, point.Axis);
    }

    public bool Paused
    {
        get => _frozen is not null;
        set
        {
            _frozen = value ? ([.. _rows.Values], Clock.Now) : null;
            Raise();
        }
    }

    // Reading

    public void Open()
    {
        store.Reopened += Load;
        store.Received += Hear;
        store.Want(Feed, EventKind.FlowOpened, EventKind.FlowClosed, EventKind.FlowRejected, EventKind.Traffic);
        Load();
    }

    public void Close()
    {
        store.Reopened -= Load;
        store.Received -= Hear;
        store.Want(Feed);
        Held = false;
        _read++;
    }

    /// <summary>Lets go of what it read, which opening it reads again. What was looked for stays.</summary>
    public void Forget()
    {
        _rows.Clear();
        _running.Clear();
        _speeds.Clear();
        _refused.Clear();
        (Loaded, _standing) = (false, null);
        Raise();
    }

    private async void Load()
    {
        int read = ++_read;
        ulong now = Clock.Now, since = now - WindowMs;
        var pages = await Task.WhenAll(
            store.ReadFlows(new() { Limit = MostFinished, Scope = FlowScope.Active }),
            store.ReadFlows(new() { Limit = MostFinished, Scope = FlowScope.Closed, SinceMs = since }),
            // The kernel takes a time only for closed ones; what is too old goes with the next second.
            store.ReadFlows(new() { Limit = MostFinished, Scope = FlowScope.Rejected }));
        if (read != _read || pages.All(p => p is null)) return;
        // What events told while the pages were read is newer than the pages.
        var told = Loaded ? [] : _rows.Values.ToList();
        _rows.Clear();
        _running.Clear();
        _speeds.Clear();
        foreach (var flow in pages.Where(p => p is not null).SelectMany(p => p!.Flows)) Put(FlowRow.Of(flow));
        foreach (var row in told) if (!row.Active || !_rows.ContainsKey(row.Key)) Put(row);
        _endsReadMs = pages[1] is null ? since : now;
        Loaded = true;
        Raise();
    }

    private void Put(FlowRow row)
    {
        _rows[row.Key] = row;
        if ((row.Flow.Detail?.ProcessPath ?? row.Flow.Process) is { } program && program.Contains('\\')) _programs[row.Names.Source.Key] = program;
        if (row.Active) _running[row.Id] = row.Key;
        else
        {
            _speeds.Remove(row.Key);
            if (_running.GetValueOrDefault(row.Id) == row.Key) _running.Remove(row.Id);
        }
    }

    private void Hear(Notice notice)
    {
        switch (notice)
        {
            case Notice.FlowOpened { Data: var flow }:
                Put(FlowRow.Of(flow));
                break;
            case Notice.FlowClosed { Data: var end }:
                if (!_running.TryGetValue(end.Id, out string? key)) return;
                // The record of the refusals is all there is to it then.
                if (end.OnlyRefused == true)
                {
                    _rows.Remove(key);
                    _running.Remove(end.Id);
                    return;
                }
                Put(_rows[key].Ended(end, Clock.Now));
                break;
            case Notice.FlowRejected { Data: var refused }:
                // It lacks the way, the network and the time, which the record has.
                _refused.Add(refused.Id);
                break;
            case Notice.Traffic { Data: var sample }:
                var moved = sample.Flows.ToDictionary(f => f.Id);
                foreach (var (id, open) in _running)
                {
                    var now = _rows[open] = moved.TryGetValue(id, out var t) ? _rows[open].Moved(t) : _rows[open].Idle();
                    var was = _speeds.GetValueOrDefault(open);
                    if (now.RateNow > 0 || was.Down + was.Up > 0) _speeds[open] = (Even(was.Down, now.Flow.DownloadRate), Even(was.Up, now.Flow.UploadRate));
                }
                Trim();
                ReadRefused();
                ReadEnds(sample.Point.TimeMs);
                break;
            default: return;
        }
        // Openings and endings show with the next second of traffic, not one by one.
        if (notice is Notice.Traffic && !Paused && _evidence is null) Raise();
    }

    /// <summary>The kernel's records of the refusals it told of.</summary>
    private async void ReadRefused()
    {
        if (_refused.Count == 0 || _readsRefused) return;
        int read = _read, heard = _refused.Count;
        _readsRefused = true;
        var list = await store.ReadFlows(new() { Limit = (uint)Math.Min(heard, MostFinished), Scope = FlowScope.Rejected });
        _readsRefused = false;
        if (read != _read || list is null) return;
        _refused.RemoveRange(0, heard);
        foreach (var flow in list.Flows) Put(FlowRow.Of(flow));
        if (!Paused && _evidence is null) Raise();
    }

    /// <summary>The kernel tells of no connection that did not come about; only its record says so.</summary>
    private async void ReadEnds(ulong now)
    {
        if (!Loaded || _readsEnds || now < _endsReadMs + EndsMs) return;
        int read = _read;
        _readsEnds = true;
        var ended = await store.ReadFlows(new() { Limit = MostFinished, Scope = FlowScope.Closed, SinceMs = _endsReadMs - LateMs });
        _readsEnds = false;
        if (read != _read || ended is null) return;
        _endsReadMs = now;
        foreach (var flow in ended.Flows) Put(FlowRow.Of(flow));
        if (ended.Flows.Count > 0 && !Paused && _evidence is null) Raise();
    }

    private static double Even(double was, ulong now) => was * 0.5 + now * 0.5 is >= 1 and var speed ? speed : 0;

    private void Trim()
    {
        ulong now = Clock.Now, since = now > WindowMs ? now - WindowMs : 0;
        var finished = _rows.Values.Where(r => !r.Active).ToList();
        if (finished.Count > MostFinished) finished.Sort((a, b) => (b.Flow.EndedMs ?? 0).CompareTo(a.Flow.EndedMs ?? 0));
        for (int i = 0; i < finished.Count; i++)
            if (i >= MostFinished || (finished[i].Flow.EndedMs ?? 0) < since) _rows.Remove(finished[i].Key);
    }

    // The list

    /// <summary>All there is to list, an app's tries of one name as one.</summary>
    private IReadOnlyList<FlowRow> Kept => _kept ??= FlowRow.Joined(_evidence?.Rows ?? _frozen?.Rows ?? (IReadOnlyCollection<FlowRow>)_rows.Values);

    /// <summary>A connection as it is now, or was when the list was paused.</summary>
    public FlowRow? Find(string key)
    {
        var row = _evidence is null && _frozen is null ? _rows.GetValueOrDefault(key) : null;
        // One that the list has under the first of its kind is still the one it was.
        return row is { Repeated: null } ? row : Kept.FirstOrDefault(r => r.Key == key) ?? row;
    }

    private static readonly FlowScopeView[] States = [FlowScopeView.Active, FlowScopeView.Failed, FlowScopeView.Refused];

    private static bool In(FlowRow r, FlowScopeView view) => view switch
    {
        FlowScopeView.Active => r.Outcome == FlowOutcome.Active, FlowScopeView.Failed => r.Outcome == FlowOutcome.Failed,
        FlowScopeView.Refused => r.Outcome == FlowOutcome.Refused, _ => true,
    };

    public FlowListing Listing => _listing ??= Make();

    private FlowListing Make()
    {
        ulong now = _frozen?.AtMs ?? Clock.Now;
        string? network = Network;
        bool whole = _evidence is not null;
        List<FlowRow> all = _evidence is not null ? [.. Kept]
            : [.. Kept.Where(r => r.Within(now - (ulong)_minutes * Traffic.MinuteMs, now + 1) && (network is null || r.Flow.NetworkId is null || r.Flow.NetworkId == network))];
        var filters = Filters;
        // The kernel's own connections show to someone who asks for them, not among the user's.
        bool Shown(FlowRow r) => whole || !r.Names.Source.Key.IsOwn || Chosen(FlowAxis.Source)?.Key == r.Names.Source.Key;
        var within = all.Where(Shown).ToList();
        // The list on the left keeps what its own kind of choice leaves out, or there would be nothing to change it to.
        var others = (_axis == FlowAxis.Source ? all : within).Where(r => r.Matches(_search) && filters.All(f => f.Axis == _axis || r.IsOf(f.Key))).ToList();
        var found = Chosen(_axis) is { } own ? others.Where(r => r.IsOf(own.Key)).ToList() : others.Where(Shown).ToList();
        var counts = States.ToDictionary(v => v, v => found.Count(r => In(r, v)));
        counts[FlowScopeView.All] = found.Count;
        var groups = others.Where(r => In(r, _view)).GroupBy(r => r.Of(_axis).Key).Select(g => new FlowGroup(g.First().Of(_axis), g.Count(), HostReach.Of(g, _ => false).Said(g.Key), _troubles.Of(g.Key, g)))
            .OrderBy(g => !whole && g.Point.Key.IsOwn).ThenByDescending(g => g.Count).ThenBy(g => g.Point.Title, StringComparer.CurrentCulture).ToList();
        // What is chosen stays listed when nothing of it is left.
        if (Chosen(_axis) is { } chosen && groups.All(g => g.Point.Key != chosen.Key)) groups.Insert(0, new(chosen, 0, Trouble: _troubles.At(chosen.Key)));
        var active = found.Where(r => r.Active).ToList();
        return new(Ordered(found.Where(r => In(r, _view)), now), groups, within, counts, active.Aggregate(0UL, (n, r) => n + r.Flow.DownloadRate), active.Aggregate(0UL, (n, r) => n + r.Flow.UploadRate)) { Whole = whole, Alarms = found.Any(r => _troubles.Of(r) is not null) };
    }

    private IReadOnlyList<FlowRow> Ordered(IEnumerable<FlowRow> rows, ulong now)
    {
        IOrderedEnumerable<FlowRow> By<T>(Func<FlowRow, T> key, IEnumerable<FlowRow> of) => _ascending ? of.OrderBy(key) : of.OrderByDescending(key);
        IEnumerable<FlowRow> Then(IOrderedEnumerable<FlowRow> list) => _ascending ? list.ThenBy(r => r.Id) : list.ThenByDescending(r => r.Flow.StartedMs).ThenByDescending(r => r.Id);
        double Speed(FlowRow r)
        {
            if (!r.Active) return -1;
            // A list that was paused goes by exactly what it shows.
            if (_frozen is null && _speeds.TryGetValue(r.Key, out var speed)) return _order == FlowColumn.DownRate ? speed.Down : speed.Up;
            return _order == FlowColumn.DownRate ? r.Flow.DownloadRate : r.Flow.UploadRate;
        }
        List<FlowRow> Sorted(IEnumerable<FlowRow> of) => [.. Then(_order switch
        {
            FlowColumn.DownRate or FlowColumn.UpRate => By(Speed, of),
            FlowColumn.Source => By(r => r.Source, of),
            FlowColumn.Target => By(r => r.Target, of),
            FlowColumn.Protocol => By(r => r.Protocol, of),
            FlowColumn.Rule => By(r => r.Rule, of),
            FlowColumn.Exit => By(r => r.Exit, of),
            FlowColumn.Reason => By(r => r.Ending ?? "", of),
            FlowColumn.State => By(r => r.Outcome, of),
            FlowColumn.Bytes => By(r => r.Bytes, of),
            FlowColumn.FirstByte => By(r => r.Flow.Timing?.FirstDownloadMs ?? -1, of),
            FlowColumn.Length => By(r => r.Length(now) ?? 0, of),
            _ => By(r => r.Flow.StartedMs, of),
        })];
        object list = (_order, _ascending, _view, _search, _minutes, _everywhere, string.Join('\n', Filters.Select(f => f.Key)));
        bool rests = Held || Paused || _order is FlowColumn.DownRate or FlowColumn.UpRate && _standing is { } last && now < last.AtMs + RestMs;
        if (!rests || _standing is not { } standing || !Equals(standing.List, list))
        {
            var sorted = Sorted(rows);
            _standing = (sorted.Index().ToDictionary(x => x.Item.Key, x => x.Index), list, now);
            return sorted;
        }
        // What came since stands apart from the others until they move: before them where the newest are first.
        var places = standing.Places;
        var all = rows.ToList();
        var came = Sorted(all.Where(r => !places.ContainsKey(r.Key)));
        if (came.Count > 0)
        {
            bool first = _order == FlowColumn.Started && !_ascending;
            int from = places.Count == 0 ? 0 : first ? places.Values.Min() - came.Count : places.Values.Max() + 1;
            foreach (var (i, row) in came.Index()) places[row.Key] = from + i;
        }
        return [.. all.OrderBy(r => places[r.Key])];
    }

    /// <summary>Whether some connections of the period could not be read.</summary>
    public bool Partial => _evidence?.Partial == true || _rows.Count - _running.Count >= MostFinished;

    /// <summary>The time the list is of: now, or when it was paused.</summary>
    public ulong At => _frozen?.AtMs ?? Clock.Now;

    /// <summary>What an app's program is, for its icon: only its connections say.</summary>
    public string? Program(LinkKey app) => _programs.GetValueOrDefault(app);

    /// <summary>The program of a connection, or that of the app's others: a running one often lacks it.</summary>
    public string? ProgramOf(FlowRow row) => row.Flow.Detail?.ProcessPath ?? Program(row.Names.Source.Key) ?? row.Flow.Process;

    /// <summary>Ends the given connections. The kernel's event says when each is gone.</summary>
    public Task End(IEnumerable<FlowRow> rows) => store.Perform(L.Get("CouldNotDisconnect"), async () =>
    {
        foreach (var row in rows.Where(r => r.Active).ToList())
        {
            await store.Connection.Call(Methods.FlowsClose, new CloseFlows { Selection = new CloseSelection.FlowId { FlowIdValue = row.Id } });
        }
        Load();
    });
}
