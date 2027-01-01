using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>Whether the kernel runs, as the home page and the tray say it.</summary>
public enum RunState { Running, Starting, Stopped, Failed }

/// <summary>
/// The kernel's state for the life of the app, on the thread that made it (the UI's). Pages
/// read it and redraw on its events; it subscribes to traffic only while something shows it.
/// </summary>
public sealed partial class KernelStore
{
    /// <summary>The name written into the kernel's history for changes made here.</summary>
    public const string Actor = "Windows App";

    private static readonly HashSet<EventKind> BaseKinds =
    [
        EventKind.ConfigApplied, EventKind.SelectorChanged, EventKind.GroupSwitched, EventKind.ModeChanged, EventKind.LatencyTested,
        EventKind.RuleSetUpdated, EventKind.RuleSetFailed, EventKind.OverlayAdded, EventKind.OverlayRemoved, EventKind.OverlayExpired,
        EventKind.OverlayInvalidated, EventKind.CaptureChanged, EventKind.SubscriptionUpdated, EventKind.SubscriptionFailed,
        EventKind.ProfileChanged, EventKind.ProfileListChanged, EventKind.NetworkChanged, EventKind.NetworkNamed,
        EventKind.AttentionRaised, EventKind.AttentionUpdated, EventKind.AttentionResolved,
        EventKind.ManagedPending, EventKind.ManagedFailed, EventKind.AgentChanges, EventKind.LinkChanged, EventKind.FollowChanged, EventKind.UpdateChanged,
    ];

    private readonly SynchronizationContext? _context = SynchronizationContext.Current;
    private readonly Dictionary<string, IReadOnlySet<EventKind>> _wanted = [];
    private readonly HashSet<string> _trafficFor = [];
    private readonly Dictionary<string, LatencyResult> _latency = [];
    // Tests in flight, each with the outbounds it still waits for; rounds can overlap.
    /// <summary>The tests under way. Replaced, never changed, so that whoever goes through it is not disturbed.</summary>
    private IReadOnlyList<HashSet<string>> _rounds = [];
    private bool _changedPosted, _latencyPosted;
    // A read that a newer one or an event overtook is dropped.
    private int _infoRead, _stateRead, _configRead, _secondsRead;
    private Task _readingSeconds = Task.CompletedTask;
    private readonly Func<NetworkIdentity, Task<string?>>? _readNetworkName;
    private int _networkRead;
    private string? _localName;
    private string? _catalogBuild;
    private string? _proxyInbound;

    public IKernelConnection Connection { get; }

    /// <summary>Anything but traffic and latency changed; several changes in a row raise it once.</summary>
    public event Action? Changed;
    /// <summary>A second of traffic arrived.</summary>
    public event Action<TrafficPoint>? Ticked;
    /// <summary>Latency results or running tests changed.</summary>
    public event Action? LatencyChanged;
    /// <summary>Every event, for the pages that asked for its kind (<see cref="Want"/>).</summary>
    public event Action<Notice>? Received;
    /// <summary>The connection opened or lost events: pages read their data again.</summary>
    public event Action? Reopened;

    public ConnectionStatus Status { get; private set; } = new ConnectionStatus.Stopped();
    /// <summary>What the kernel is and carries was asked for: only then can anything be said of it. It stays so when the kernel is lost, as what was read does.</summary>
    public bool Loaded { get => _live?.Loaded ?? field; private set; }
    public DaemonInfo? Info { get; internal set; }
    public RuntimeState? Runtime { get; private set; }
    /// <summary>
    /// Counts what the kernel did that can send connections another way: a group uses another
    /// member, the rules, the mode or the network changed. What it said of ways before is old.
    /// </summary>
    public int Turns { get; private set; }
    public Catalog Catalog { get; private set; } = Catalog.Empty;
    public ConfigView? Config { get; private set; }
    public ConfigSummary Summary { get; private set; } = ConfigSummary.Empty;
    public DeviceSettings? Device { get; private set; }
    public CaptureStatus? Capture { get; private set; }
    public bool CaptureExternal { get; private set; }
    public bool CaptureBusy { get; private set; }
    public bool RunBusy { get; private set; }
    /// <summary>What needs the user, the most urgent first.</summary>
    public IReadOnlyList<AttentionItem> Attention { get; private set; } = [];
    /// <summary>What coding agents changed lately and still holds, the latest first.</summary>
    public IReadOnlyList<AgentChange> AgentChanges { get; private set; } = [];
    /// <summary>The one being put back.</summary>
    public ulong? Undoing { get; private set; }
    public IReadOnlyDictionary<string, NetworkIdentity> Networks { get; private set; } = new Dictionary<string, NetworkIdentity>();
    /// <summary>The last minute, a point a second.</summary>
    public IReadOnlyList<TrafficPoint> Seconds { get; private set; } = [];
    /// <summary>The last failed action in words, until the next one.</summary>
    public string? ActionError { get; private set; }

    public KernelStore(IKernelConnection connection, Func<NetworkIdentity, Task<string?>>? readNetworkName = null) =>
        (Connection, _readNetworkName) = (connection, readNetworkName);

    public void Start()
    {
        _ = Listen();
        Connection.Subscribe(Kinds);
        Connection.Start();
    }

    /// <summary>Connects now rather than after the usual wait.</summary>
    public void Reconnect()
    {
        if (Status.IsOpen) return;
        Connection.Stop();
        Connection.Start();
    }

    private async Task Listen()
    {
        await foreach (var signal in Connection.Signals) Handle(signal);
    }

    // What the app shows

    public bool Standby => Capture?.Standby ?? Info?.Standby ?? false;
    /// <summary>Since when it has carried traffic: since it was started here, though the kernel runs on while it is stopped.</summary>
    public ulong? ActiveSince => Standby ? null : Info?.ActiveSinceMs ?? (Info is { StartedAtMs: > 0 and var at } ? at : null);

    public RunState State => Status switch
    {
        ConnectionStatus.Open when !Loaded => RunState.Starting,
        ConnectionStatus.Open => Standby ? RunState.Stopped : RunState.Running,
        ConnectionStatus.Connecting => RunState.Starting,
        _ => RunState.Stopped,
    };

    /// <summary>The switches' state; null when there is none to show.</summary>
    public CaptureLook? CaptureLook =>
        Status.IsOpen && Capture is { PlatformControlled: false, Standby: false } c ? new(c, CaptureExternal) : null;

    public RatePoint Current => Seconds.Count > 0 ? Traffic.Rate(Seconds[^1], Clock.Now) : default;

    /// <summary>The configuration in use has nothing to connect through yet, and nobody supplies it.</summary>
    public bool IsBlank => Status.IsOpen && !Followed && Config?.File.Config is { } config && !Summary.Components.Any(c => c.Role is Role.Node or Role.Group)
        && !DeviceShape.List(config, "subscriptions").Any() && !config.TryGetProperty("managed", out _);

    public string Mode => Runtime?.Mode ?? "rule";
    public IReadOnlyList<string> Modes => Runtime?.Modes is { Count: > 0 } listed ? listed : Summary.Modes(Runtime?.Mode);

    /// <summary>Every group, manual and automatic, in configuration order, then any the configuration did not list.</summary>
    public IReadOnlyList<string> Groups
    {
        get
        {
            if (Runtime is not { } r) return [];
            var all = r.Groups.Keys.Union(r.Selectors.Keys).ToHashSet();
            var known = Summary.Components.Where(c => c.Role == Role.Group && all.Contains(c.Name)).Select(c => c.Name).ToList();
            return [.. known, .. all.Except(known).Order(StringComparer.Ordinal)];
        }
    }

    public GroupStatus? Group(string tag) => Runtime?.Groups.GetValueOrDefault(tag);
    /// <summary>Whether the user chooses the group's member; an automatic group picks its own.</summary>
    public bool IsManual(string group) => Group(group)?.Manual ?? Runtime?.Selectors.ContainsKey(group) ?? false;
    /// <summary>The groups the user made and chooses the member of.</summary>
    public IReadOnlyList<string> Choices => [.. Groups.Where(IsManual).Except(Summary.Subscriptions)];
    public IReadOnlyList<string> Members(string group) =>
        Group(group)?.Members ?? Runtime?.Subscriptions?.GetValueOrDefault(group)?.Select(n => n.Name).ToList() ?? [];
    /// <summary>A node a subscription brought, which the configuration does not have.</summary>
    private SubscriptionNode? Imported(string tag) => Runtime?.Subscriptions?.Values.SelectMany(nodes => nodes).FirstOrDefault(n => n.Name == tag);
    public string? Selected(string group) => Runtime?.Selectors.GetValueOrDefault(group) ?? Group(group)?.Tcp;

    /// <summary>What kind of outbound a tag is: `Naive`, `Snell`, `选择组`.</summary>
    public string? TypeLabel(string tag) => Summary.Find(tag) is { } c ? Catalog.Label(c)
        : Imported(tag) is { } node ? Catalog.Label(node.Protocol)
        : Group(tag) is { } g ? Catalog.Label(g.Kind.Name()) : null;

    /// <summary>Whether a node leaves its server's certificate unchecked.</summary>
    public bool Insecure(string tag) => Summary.Find(tag) is { } c ? DeviceShape.Get(DeviceShape.Get(c.Value, "tls"), "insecure") is { ValueKind: JsonValueKind.True }
        : Imported(tag)?.Insecure == true;

    /// <summary>The tag's own last result.</summary>
    public LatencyResult? Measured(string tag) => _latency.GetValueOrDefault(tag);
    public IReadOnlyDictionary<string, LatencyResult> Latencies => _latency;
    public bool IsTesting(string tag) => _rounds.Any(r => r.Contains(tag));

    public bool IsTestingAny => _rounds.Any(r => r.Count > 0);

    /// <summary>The latency of what a tag leads to now, following nested groups; from the given results, or the last ones.</summary>
    public LatencyResult? Latency(string tag, IReadOnlyDictionary<string, LatencyResult>? results = null)
    {
        for (int i = 0; i < 8; i++)
        {
            if ((results ?? _latency).GetValueOrDefault(tag) is { } r) return r;
            if (Selected(tag) is not { } next) return null;
            tag = next;
        }
        return null;
    }

    /// <summary>Only the current network has a local name. Never send it to the kernel: a reported Wi-Fi name would also change routing.</summary>
    public string? NetworkName(string id) => NetworkOf(id) is { } n ? NetworkNames.Label(n, LocalName(n)) : null;
    public string NetworkFallback(NetworkIdentity n) => NetworkNames.Fallback(n, LocalName(n));
    private string? LocalName(NetworkIdentity n) => Info?.Network?.Id == n.Id ? _localName : null;
    public NetworkIdentity? NetworkOf(string id) => Info?.Network?.Id == id ? Info.Network : Networks.GetValueOrDefault(id);

    /// <summary>Windows can finish identifying a connection after the kernel, or change its name on the same route.</summary>
    public async Task RefreshNetworkName()
    {
        int read = ++_networkRead;
        if (_readNetworkName is null || !Status.IsOpen || Info?.Network is not { Kind: NetworkKind.Wifi or NetworkKind.Wired } n) return;
        var name = await _readNetworkName(n);
        if (read != _networkRead || _localName == name) return;
        _localName = name;
        Raise();
    }

    // Demand

    /// <summary>Marks something on screen that shows traffic; it is subscribed while any does.</summary>
    /// <returns>Done when what there is of the last minute was read.</returns>
    public Task ShowTraffic(string key, bool on)
    {
        bool before = _trafficFor.Count > 0;
        if (on) _trafficFor.Add(key); else _trafficFor.Remove(key);
        bool after = _trafficFor.Count > 0;
        // Opening the page from the tray can join the history read started by hovering the icon.
        if (before == after) return on ? _readingSeconds : Task.CompletedTask;
        Connection.Subscribe(Kinds);
        if (after) return LoadSeconds();
        _secondsRead++;
        Seconds = [];
        return Task.CompletedTask;
    }

    /// <summary>Asks for more event kinds while a page shows them; none ends it.</summary>
    public void Want(string key, params EventKind[] kinds)
    {
        if (kinds.Length > 0) _wanted[key] = kinds.ToHashSet(); else _wanted.Remove(key);
        Connection.Subscribe(Kinds);
    }

    private HashSet<EventKind> Kinds
    {
        get
        {
            var kinds = BaseKinds.ToHashSet();
            if (_trafficFor.Count > 0) kinds.Add(EventKind.TrafficTotal);
            foreach (var more in _wanted.Values) kinds.UnionWith(more);
            return kinds;
        }
    }

    // Actions

    /// <summary>Runs a call; a failure is shown (<see cref="ActionError"/>) and the state read again.</summary>
    public async Task<bool> Perform(string failure, Func<Task> body)
    {
        SetError(null);
        try
        {
            await body();
            return true;
        }
        catch (Exception e) when (EditDesk.Expected(e))
        {
            SetError(L.F("WithDetail", failure, ReasonText.Of(e)));
            await LoadState();
            return false;
        }
    }

    /// <summary>Has another configuration used. It takes long enough to be seen, and ends when what is known here is of that one.</summary>
    public async Task<bool> Use(string profile)
    {
        var seen = DisplayDelay(Seen);
        bool done = await Perform(L.Get("SwitchFailed"), () => Connection.Call(Methods.ProfileSwitch, new ProfileSelection { Actor = Actor, Name = profile }));
        await seen;
        if (done) await Reload();
        return done;
    }

    /// <summary>How long an update or a change of configurations shows at least: one the provider has nothing new for ends before anyone sees it began.</summary>
    internal static readonly TimeSpan Seen = TimeSpan.FromMilliseconds(700);
    internal Func<TimeSpan, Task> DisplayDelay { get; set; } = Task.Delay;
    private readonly HashSet<string> _updating = [];

    public bool IsUpdating(string source) => _updating.Contains(source);

    /// <summary>Has the kernel download a subscription now, unless it does already.</summary>
    /// <returns>Why the kernel could not be asked; a download that failed is in the subscription's status.</returns>
    public async Task<string?> UpdateSource(string source)
    {
        if (!_updating.Add(source)) return null;
        Raise();
        var seen = DisplayDelay(Seen);
        string? wrong = null;
        try
        {
            await Connection.Call(Methods.SubscriptionUpdate, new SubscriptionUpdate { Name = source }, TimeSpan.FromSeconds(90));
        }
        catch (Exception e) when (EditDesk.Expected(e))
        {
            wrong = ReasonText.Of(e);
        }
        // The nodes of one not in use change without an event.
        if (!Runs) await LoadConfig();
        await seen;
        _updating.Remove(source);
        Raise();
        return wrong;
    }

    /// <summary>Where a rule can send connections: groups, direct, then nodes and endpoints.</summary>
    public IReadOnlyList<string> Destinations => [.. Summary.Components.Where(c => c.Role is not Role.Block).OrderBy(c => c.Role == Role.Group ? 0 : c.Role == Role.Direct ? 1 : 2).Select(c => c.Name)];

    /// <summary>Puts back what an agent changed, the configuration file included.</summary>
    /// <returns>Whether it stayed as it is because someone changed things since, which is worth a look.</returns>
    public async Task<bool> UndoAgent(ulong id)
    {
        if (Undoing is not null) return false;
        Undoing = id;
        SetError(null);
        Raise();
        try
        {
            await Connection.Call(Methods.AgentUndo, new AgentChangeId { Id = id });
        }
        catch (RpcException e) when (e.Code is ErrorCode.FileChanged or ErrorCode.GenerationConflict)
        {
            // The kernel may not have read the later change yet; the answer holds all the same.
            AgentChanges = [.. AgentChanges.Select(c => c.Id == id ? c with { Undoable = false } : c)];
            SetError(L.Get("UndoConflict"));
            return true;
        }
        catch (RpcException e) when (e.Code == ErrorCode.NotFound)
        {
            // Undone elsewhere, or too long ago: the list says what there is.
            await LoadAgentChanges();
        }
        catch (Exception e) when (e is RpcException or JsonException or IOException)
        {
            SetError(L.F("UndoFailure", ReasonText.Of(e)));
        }
        finally
        {
            Undoing = null;
            Raise();
        }
        return false;
    }

    public void SetError(string? text)
    {
        if (ActionError == text) return;
        ActionError = text;
        Raise();
    }

    /// <summary>What this app wrote into the configuration last; null once it was taken back.</summary>
    internal WrittenText? Written
    {
        // Kept in one place, so that a page that comes back to another configuration still knows it.
        get => _live is { } live ? live.Written : field;
        set
        {
            if (_live is { } live) live.Written = value; else field = value;
        }
    }

    /// <summary>Points a group at a member; `policy` says what becomes of the connections it already carries.</summary>
    public Task Select(string group, string member, ConnectionPolicy? policy = null)
    {
        if (!Runs || !IsManual(group) || Selected(group) == member) return Task.CompletedTask;
        SetSelected(group, member);
        return Perform(L.Get("CouldNotSwitchNode"), () => Connection.Call(Methods.SelectorSelect, new Selection { Group = group, Member = member, ConnectionPolicy = policy }));
    }

    public Task SetMode(string mode)
    {
        if (Runtime is not { } r || r.Mode == mode) return Task.CompletedTask;
        Runtime = r with { Mode = mode };
        Raise();
        return Perform(L.Get("CouldNotSwitchMode"), async () =>
        {
            await Connection.Call(Methods.ModeSet, new Mode { ModeValue = mode });
            await LoadState();
        });
    }

    /// <summary>Tests a group's members or the given outbounds; every group's members when empty.</summary>
    public async Task Test(params string[] outbounds)
    {
        if (!Runs) return;
        var round = TestTargets(outbounds);
        _rounds = [.. _rounds, round];
        RaiseLatency();
        // The reply also holds probes the kernel dropped after the path changed; only the
        // published results and the state describe what runs now.
        await Perform(L.Get("TestFailed"), () => Connection.Call(Methods.OutboundsTest, new LatencyTest { Outbounds = outbounds }, TimeSpan.FromSeconds(60)));
        _rounds = [.. _rounds.Where(r => r != round)];
        await LoadState();
        RaiseLatency();
    }

    /// <summary>The outbounds a test measures, as the kernel expands them: groups stand for their members, nested ones too.</summary>
    private HashSet<string> TestTargets(IReadOnlyList<string> outbounds)
    {
        var found = new HashSet<string>();
        void Visit(string tag, int depth)
        {
            var members = Members(tag);
            if (members.Count == 0 || depth > 8) found.Add(tag);
            else foreach (string m in members) Visit(m, depth + 1);
        }
        foreach (string tag in outbounds.Count > 0 ? outbounds : Groups) Visit(tag, 0);
        return found;
    }

    public Task SetTun(bool on) => SetCapture(new CaptureUpdate { Tun = on });

    /// <summary>Both ways at once.</summary>
    public Task SetCapture(bool systemProxy, bool tun) => SetCapture(new CaptureUpdate { SystemProxy = systemProxy, Tun = tun });

    /// <summary>
    /// Turns the system proxy on or off, leaving TUN as it is. It points at the inbound it
    /// last used, or the first there is; with none, the local proxy is turned on with it.
    /// </summary>
    public Task SetSystemProxy(bool on) => SetCapture(new CaptureUpdate { SystemProxy = on });

    /// <summary>Points the system proxy, which is on, at another inbound.</summary>
    public Task PointSystemProxy(string inbound) => SetCapture(new CaptureUpdate { SystemProxy = true, Inbound = inbound });

    /// <summary>Asks for the desired capture again, after the system was changed under it.</summary>
    public Task RestoreCapture() => Capture?.Desired is not { } d ? Task.CompletedTask
        : SetCapture(new CaptureUpdate { SystemProxy = d.SystemProxy, Tun = d.Tun, Inbound = d.SystemProxy ? d.Inbound : null });

    /// <summary>Lets everything go direct for a while, to sign in to the network.</summary>
    public Task Bypass() => Perform(L.Get("CouldNotTemporarilySwitchToDirect"), () => Connection.Call(Methods.CaptiveBypass, new Empty()));

    /// <summary>Asks the provider the configuration follows as a whole for what it has now.</summary>
    public async Task UpdateProvider()
    {
        await Perform(L.Get("UpdateFailure"), () => Connection.Call(Methods.ManagedUpdate, new ProfileQuery(), TimeSpan.FromSeconds(60)));
        if (!Runs) await LoadConfig();
    }

    private async Task SetCapture(CaptureUpdate update)
    {
        if (CaptureBusy) return;
        CaptureBusy = true;
        Raise();
        bool done = await Perform(L.Get("CouldNotSwitchTrafficCapture"), async () =>
        {
            if (update is { SystemProxy: true, Inbound: null })
            {
                if (await ProxyInbound(update.Tun) is not { } inbound)
                {
                    await LoadConfig();
                    await LoadCapture();
                    return;
                }
                update = update with { Inbound = inbound };
            }
            SetCapture(await Connection.Call(Methods.CaptureSet, update), external: false);
        });
        if (!done) await LoadCapture();
        CaptureBusy = false;
        Raise();
    }

    /// <summary>The inbound the system proxy points at; null after the local proxy was turned on with it, there being none.</summary>
    private async Task<string?> ProxyInbound(bool? tun)
    {
        for (int again = 5; ; again--)
        {
            var device = await Connection.Call(Methods.DeviceGet);
            var known = DeviceShape.ProxyInbounds(device.Settings);
            if ((_proxyInbound is { } last && known.Contains(last) ? last : known.FirstOrDefault()) is { } inbound) return inbound;
            var changes = DeviceShape.ToggleProxy(true, device.Settings);
            changes["capture"] = Wire.Write(new CaptureSettings { SystemProxy = true, Tun = tun ?? Capture?.Desired.Tun ?? false, Inbound = DeviceShape.ProxyName(device.Settings) });
            try
            {
                // The same generation for the write, so a listener added meanwhile is not replaced.
                await Connection.Call(Methods.DeviceSet, new DeviceUpdate { BaseGeneration = device.Generation, Changes = Wire.Write(changes) });
                return null;
            }
            catch (RpcException e) when (e.Code == ErrorCode.GenerationConflict && again > 0)
            {
                // Something else changed meanwhile, as a subscription does when its first download arrives: see what there is now.
            }
        }
    }

    private void SetCapture(CaptureStatus? status, bool external)
    {
        Capture = status;
        CaptureExternal = external;
        if (status?.Desired is { SystemProxy: true, Inbound: { } inbound }) _proxyInbound = inbound;
        Raise();
    }

    /// <summary>Waits for a kernel that was just begun to be looked for.</summary>
    public async Task<bool> Opened(TimeSpan patience)
    {
        for (var until = DateTime.UtcNow + patience; !Status.IsOpen; await Task.Delay(50))
        {
            if (DateTime.UtcNow >= until) return false;
        }
        return true;
    }

    /// <summary>
    /// Starts or stops the kernel's work (`standby.set`): on standby it still answers, but
    /// nothing listens and its changes to the system are taken back.
    /// </summary>
    /// <returns>Whether it did.</returns>
    public async Task<bool> SetRunning(bool on)
    {
        RunBusy = true;
        Raise();
        bool done = await Perform(on ? Words.Reason("overlay.start_failed") : L.Get("CouldNotStop"), () => Connection.Call(Methods.StandbySet, new Standby { StandbyValue = !on }, TimeSpan.FromSeconds(30)));
        await LoadInfo();
        await LoadCapture();
        RunBusy = false;
        Raise();
        return done;
    }

    private readonly SemaphoreSlim _deviceWrite = new(1);
    private PortEditor? _proxyPort, _panelPort;
    public PortEditor ProxyPort => _proxyPort ??= new(this, panel: false);
    public PortEditor PanelPort => _panelPort ??= new(this, panel: true);

    /// <summary>Build each edit from the generation reloaded after the preceding write.</summary>
    public async Task<bool> SetDevice(Func<JsonElement, Dictionary<string, JsonElement>?> edit)
    {
        await _deviceWrite.WaitAsync();
        try
        {
            if (Device is not { } device || edit(device.Settings) is not { } changes) return false;
            bool done = await Perform(L.Get("CouldNotChangeSettings"), () =>
                Connection.Call(Methods.DeviceSet, new DeviceUpdate { BaseGeneration = device.Generation, Changes = Wire.Write(changes) }));
            await LoadConfig();
            await LoadCapture();
            return done;
        }
        finally { _deviceWrite.Release(); }
    }

    /// <summary>Names a network, or drops its name.</summary>
    public Task RenameNetwork(string id, string? name) => Perform(L.Get("RenameFailed"), async () =>
        Named(await Connection.Call(Methods.NetworkSetName, new NetworkNaming { Network = id, Name = string.IsNullOrWhiteSpace(name) ? null : name.Trim() })));

    // Signals

    public void Handle(KernelSignal signal)
    {
        switch (signal)
        {
            case KernelSignal.Status s:
                Status = s.Value;
                if (!Status.IsOpen)
                {
                    _networkRead++;
                    _localName = null;
                    _infoRead++;
                    _stateRead++;
                    _configRead++;
                    _secondsRead++;
                    _rounds = [];
                    Attention = [];
                    AgentChanges = [];
                    RaiseLatency();
                }
                Raise();
                break;
            case KernelSignal.Opened or KernelSignal.Update { Value: Update.Lost }:
                _ = Refresh();
                break;
            case KernelSignal.Update { Value: Update.Event { EventValue: { } notice } }:
                Apply(notice);
                Received?.Invoke(notice);
                break;
        }
    }

    private static bool TurnsWays(Notice notice) => notice is Notice.SelectorChanged or Notice.GroupSwitched or Notice.ModeChanged or Notice.NetworkChanged
        or Notice.ConfigApplied or Notice.RuleSetUpdated or Notice.SubscriptionUpdated
        or Notice.OverlayAdded or Notice.OverlayRemoved or Notice.OverlayExpired or Notice.OverlayInvalidated;

    private void Apply(Notice notice)
    {
        if (notice is not (Notice.Traffic or Notice.TrafficTotal) && Info is { } info && notice.Generation > info.Generation)
            Info = info with { Generation = notice.Generation };
        if (TurnsWays(notice))
        {
            Turns++;
            Raise();
        }
        switch (notice)
        {
            case Notice.TrafficTotal { Data: var point } when _trafficFor.Count > 0:
                if (Seconds.Count > 0 && Seconds[^1].TimeMs >= point.TimeMs) break;
                Seconds = [.. Seconds.TakeLast(59), point];
                Ticked?.Invoke(point);
                break;
            case Notice.ModeChanged { Data: var change }:
                if (Runtime is { } r) Runtime = r with { Mode = change.Mode };
                Raise();
                break;
            case Notice.SelectorChanged { Data: var s }:
                SetSelected(s.Group, s.Member);
                break;
            case Notice.GroupSwitched { Data: var s }:
                if (Runtime is { } state && state.Groups.GetValueOrDefault(s.Group) is { } g)
                {
                    g = s.Network == Network.Udp ? g with { Udp = s.Member } : g with { Tcp = s.Member };
                    Runtime = state with { Groups = new Dictionary<string, GroupStatus>(state.Groups) { [s.Group] = g } };
                    Raise();
                }
                break;
            case Notice.LatencyTested { Data: var result } when notice.Generation >= (Info?.Generation ?? 0):
                _latency[result.Outbound] = result;
                // One result answers the oldest test waiting for it.
                _rounds.FirstOrDefault(round => round.Contains(result.Outbound))?.Remove(result.Outbound);
                RaiseLatency();
                break;
            case Notice.ConfigApplied:
                _stateRead++;
                _ = Reload();
                break;
            // Its nodes are members of the groups that take of it.
            case Notice.SubscriptionUpdated:
                _ = LoadState();
                break;
            case Notice.ProfileChanged or Notice.ProfileListChanged or Notice.OverlayAdded or Notice.OverlayRemoved or Notice.OverlayExpired or Notice.OverlayInvalidated:
                _ = LoadInfo();
                if (notice is Notice.ProfileChanged) _ = LoadFollow();
                break;
            case Notice.CaptureChanged { Data: var change }:
                bool stopped = Standby;
                SetCapture(change.Status, change.External);
                // Stopped or started by another client: since when it runs is new.
                if (Standby != stopped) _ = LoadInfo();
                break;
            case Notice.NetworkChanged { Data: var change }:
                // An earlier read can still be in flight across a wake.
                _infoRead++;
                if (Info is { } old) Info = old with { Network = change.Network, NetworkResolving = false };
                else _ = LoadInfo();
                if (change.Network is { } n) Remember(n);
                _localName = null;
                _ = RefreshNetworkName();
                Raise();
                _ = LoadState();
                break;
            case Notice.NetworkNamed { Data: var network }:
                Named(network);
                break;
            case Notice.AgentChanges { Data: var list }:
                AgentChanges = list;
                Raise();
                break;
            case Notice.LinkChanged { Data: var links }:
                _linksRead++;
                Links = links;
                Raise();
                break;
            case Notice.FollowChanged { Data: var follow }:
                _followRead++;
                Follow = follow;
                Raise();
                break;
            case Notice.UpdateChanged { Data: var update }:
                SetUpdate(update);
                break;
            case Notice.AttentionRaised { Data: var item }:
                Hold(item);
                break;
            case Notice.AttentionUpdated { Data: var item }:
                Hold(item);
                // Its row says when that was from here on, which is told with nothing else.
                if (item is AttentionItem.DeviceViewing { Data.LookedMs: not null }) _ = LoadLinks();
                break;
            case Notice.AttentionResolved { Data: var gone }:
                Attention = [.. Attention.Where(a => a.Key != gone.Key)];
                Raise();
                if (gone is AttentionResolution.DeviceViewing) _ = LoadLinks();
                break;
        }
    }

    private void Hold(AttentionItem item)
    {
        Attention = [.. Attention.Where(a => a.Key != item.Key).Append(item).OrderBy(a => a.Level).ThenByDescending(a => a.SinceMs)];
        Raise();
    }

    private void SetSelected(string group, string member)
    {
        if (Runtime is not { } r || r.Selectors.GetValueOrDefault(group) == member) return;
        Runtime = r with { Selectors = new Dictionary<string, string>(r.Selectors) { [group] = member } };
        Raise();
    }

    private void Remember(NetworkIdentity n) => Networks = new Dictionary<string, NetworkIdentity>(Networks) { [n.Id] = n };

    private void Named(NetworkIdentity n)
    {
        Remember(n);
        if (Info is { } info && info.Network?.Id == n.Id) Info = info with { Network = n };
        Raise();
    }

    // Loading

    /// <summary>Reads everything again.</summary>
    public async Task Refresh()
    {
        // First, so the catalog is read again when the kernel was replaced.
        await LoadInfo();
        var rest = Task.WhenAll(LoadAttention(), LoadAgentChanges(), LoadNetworks(), LoadSeconds(), LoadLinks(), LoadFollow(), LoadUpdate());
        await Task.WhenAll(LoadState(), LoadConfig(), LoadCapture());
        if (!Loaded && Status.IsOpen)
        {
            Loaded = true;
            Raise();
        }
        await rest;
        Reopened?.Invoke();
    }

    private Task Reload() => Task.WhenAll(LoadInfo(), LoadState(), LoadConfig(), LoadFollow());

    /// <summary>The answer, or nothing when the call fails: the state on screen stays, and the connection's status says why.</summary>
    public Task<R?> Try<P, R>(RpcMethod<P, R> method, P parameters) where R : class? => Try(() => Connection.Call(method, parameters));

    /// <summary>The configuration in effect, or that of an earlier one; of `profile`, a version of its file.</summary>
    public Task<ConfigView?> Try(RpcMethod<ConfigQuery, ConfigPage> method, ulong? generation = null, string? profile = null) => Try(() => Connection.Call(method, generation, profile));

    private static async Task<R?> Try<R>(Func<Task<R>> call) where R : class?
    {
        try
        {
            return await call();
        }
        catch (Exception e) when (e is RpcException or JsonException or IOException)
        {
            return null;
        }
    }

    public Task<R?> Try<R>(RpcMethod<Empty, R> method) where R : class? => Try(method, new Empty());

    public Task<R?> Try<R>(RpcMethod<StatsQuery, R> method) where R : class? => Try(method, new StatsQuery());

    /// <summary>Asks about the configuration in use.</summary>
    public Task<R?> Try<R>(RpcMethod<ProfileQuery, R> method) where R : class? => Try(method, new ProfileQuery());

    /// <summary>The connections of a page of any size; null when they cannot be read.</summary>
    public Task<FlowList?> ReadFlows(FlowPage page) => Try(() => Connection.Flows(page));

    public async Task LoadInfo()
    {
        int read = ++_infoRead;
        if (await Try(Methods.DaemonInfo) is not { } info || read != _infoRead) return;
        bool changed = Info?.Network?.Id != info.Network?.Id;
        Info = info;
        if (info.Network is { } n) Remember(n);
        if (changed) _localName = null;
        _ = RefreshNetworkName();
        Raise();
    }

    public async Task LoadState()
    {
        if (!Runs) return;
        int read = ++_stateRead;
        if (await Try(Methods.StateGet) is not { } state || read != _stateRead) return;
        foreach (var (tag, result) in state.Latency)
            // A result read with the state may predate one that arrived meanwhile.
            if (_latency.GetValueOrDefault(tag) is not { } known || known.TestedAtMs <= result.TestedAtMs) _latency[tag] = result;
        foreach (string gone in _latency.Keys.Except(state.Latency.Keys).ToList()) _latency.Remove(gone);
        Runtime = state.Expanded();
        RaiseLatency();
        Raise();
    }

    /// <summary>The newest read of the configuration under way.</summary>
    private Task _configReading = Task.CompletedTask;

    /// <summary>Reads the configuration. One that a newer read overtakes ends with that one: what is there then is never older than this call.</summary>
    public async Task LoadConfig()
    {
        var done = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        _configReading = done.Task;
        try
        {
            await (_live is { } live ? LoadConfig(live) : ReadConfig());
            if (_configReading is var newest && newest != done.Task) await newest;
        }
        finally
        {
            done.SetResult();
        }
    }

    private async Task ReadConfig()
    {
        int read = ++_configRead;
        string build = Info is { } i ? i.Version + i.Build : "";
        if (Catalog.IsEmpty || _catalogBuild != build)
        {
            try
            {
                Catalog = new(await Connection.Call(Methods.ConfigSchema));
                _catalogBuild = build;
            }
            catch (RpcException)
            {
                // Types show by their own names until it can be read.
            }
        }
        var device = await Try(Methods.DeviceGet);
        var config = await Try(Methods.ConfigGet);
        if (read != _configRead) return;
        Device = device ?? Device;
        if (config is not null)
        {
            Config = config;
            Summary = new(config.Config, Catalog);
        }
        Raise();
    }

    public async Task LoadCapture()
    {
        var status = await Try(Methods.CaptureGet);
        SetCapture(status, external: CaptureExternal && status is not null && !new CaptureLook(status).Matches);
    }

    private async Task LoadAttention()
    {
        Attention = await Try(Methods.AttentionList) ?? [];
        Raise();
    }

    /// <summary>A kernel without the method lists none.</summary>
    private async Task LoadAgentChanges()
    {
        AgentChanges = await Try(Methods.AgentChanges) ?? [];
        Raise();
    }

    private async Task LoadNetworks()
    {
        if (await Try(Methods.NetworkList) is not { } list) return;
        var all = list.ToDictionary(n => n.Id);
        if (Info?.Network is { } n) all[n.Id] = n;
        Networks = all;
        Raise();
    }

    private Task LoadSeconds() => _trafficFor.Count == 0 ? Task.CompletedTask : _readingSeconds = ReadSeconds();

    private async Task ReadSeconds()
    {
        int read = ++_secondsRead;
        if (await Try(Methods.TrafficHistory, new TrafficQuery { Resolution = TrafficResolution.Second }) is not { } history || read != _secondsRead) return;
        // Seconds that arrived during the read stay, without those the history already has.
        ulong last = history.Points.Count > 0 ? history.Points[^1].TimeMs : 0;
        Seconds = [.. history.Points.Concat(Seconds.Where(p => p.TimeMs > last)).TakeLast(60)];
        Raise();
    }

    // Changes raised together

    private void Raise() => Post(ref _changedPosted, () =>
    {
        _changedPosted = false;
        Changed?.Invoke();
    });

    private void RaiseLatency() => Post(ref _latencyPosted, () =>
    {
        _latencyPosted = false;
        LatencyChanged?.Invoke();
    });

    private void Post(ref bool posted, Action action)
    {
        if (posted) return;
        posted = true;
        if (_context is null) action(); else _context.Post(_ => action(), null);
    }
}
