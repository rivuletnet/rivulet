using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>A run of probes to a device, up to ten, ended by the first direct answer.</summary>
public sealed record PeerPing
{
    public const int Limit = 10;

    /// <summary>One answer, or null for a probe nothing came back for.</summary>
    public IReadOnlyList<TailscalePingResult?> Samples { get; init; } = [];
    public bool Running { get; init; }
    /// <summary>Why the run could not go on; says nothing about the device.</summary>
    public string? Failure { get; init; }
    public ulong AtMs { get; init; } = Clock.Now;

    public TailscalePingResult? Answer => Samples.LastOrDefault(s => s is not null);
    public int Answered => Samples.Count(s => s is not null);

    public static string Way(TailscalePingResult r) => r.DirectAddress is not null ? Words.Direct : r.Relay is not null ? L.Get("Relay") : L.Get("UnknownPath");

    /// <summary>`探测中 3/10`, `12 ms · 直连`, `10 次均无响应`.</summary>
    public string Text => Running ? L.F("Probing", Samples.Count + 1, Limit) : Failure is { } e ? L.Get("ProbeFailed") + e
        : Answer is { } r ? Words.Join(Format.Ms(r.LatencyMs), Way(r)) : Samples.Count == 0 ? L.Get("Stopped") : L.Count("NoResponseAfterAttempt", Samples.Count);
}

/// <summary>
/// The endpoints with a page of their own, for the life of the app: the sidebar shows which
/// need the user, the pages what their peers do.
/// </summary>
public sealed class EndpointsModel
{
    private readonly KernelStore _store;
    private readonly Dictionary<(string Endpoint, string Peer), (PeerPing Ping, CancellationTokenSource Stop)> _pings = [];
    private readonly HashSet<string> _loggingIn = [];
    private readonly HashSet<string> _asked = [];
    private int _read;
    private Action<string?> _remember = _ => { };
    /// <summary>The endpoint added for a login that goes on here, and the one a login was left at when the app ended.</summary>
    private string? _joining, _left;

    public IReadOnlyList<TailscaleStatus> Tailnets { get; private set; } = [];
    public Stats? Stats { get; private set; }
    public event Action? Changed;
    /// <summary>A login the user asked for has its page.</summary>
    public event Action<string>? LoginPage;

    public EndpointsModel(KernelStore store)
    {
        _store = store;
        store.Want("endpoints", EventKind.TailscaleStatus);
        store.Changed += () =>
        {
            Settle();
            Changed?.Invoke();
        };
        store.Reopened += () => _ = Refresh();
        store.Received += notice =>
        {
            if (notice is Notice.TailscaleStatus or Notice.ConfigApplied) _ = Refresh();
        };
    }

    public KernelStore Store => _store;
    public IReadOnlyList<Component> All => [.. _store.Summary.Components.Where(c => c.Role == Role.Endpoint && EndpointKind.HasPage(c.Type))];
    public TailscaleStatus? Tailnet(string name) => Tailnets.FirstOrDefault(t => t.Name == name);
    public WireGuardView? WireGuard(string name) => _store.Summary.Find(name) is { Type: EndpointKind.WireGuard } c ? new(c, _store.Device?.Settings, _store.Runtime, Stats) : null;

    /// <summary>Whether an endpoint waits for the user: for a login, or for its keys.</summary>
    public bool NeedsUser(Component endpoint) => endpoint.Type == EndpointKind.WireGuard ? WireGuard(endpoint.Name) is { Works: false }
        : Tailnet(endpoint.Name) is { } t && (t.State == TailscaleState.NeedsLogin || t.Error is not null);

    /// <summary>Every name the configuration uses for a node, group or endpoint.</summary>
    public IReadOnlySet<string> Taken => _store.Summary.Components.Select(c => c.Name).ToHashSet();

    /// <summary>Latencies and counters change without events: the pages ask for this every few seconds.</summary>
    public async Task Refresh(bool wireGuard = false)
    {
        int read = ++_read;
        var tailnets = await _store.Try(Methods.TailscaleStatus, new TailscaleQuery());
        if (wireGuard)
        {
            Stats = await _store.Try(Methods.StatsGet) ?? Stats;
            await _store.LoadState();
            // These are not what a later reading of the tailnets replaces.
            Changed?.Invoke();
        }
        if (read != _read) return;
        Tailnets = tailnets ?? Tailnets;
        _asked.RemoveWhere(n => Tailnet(n) is { State: TailscaleState.Running });
        foreach (var t in Tailnets.Where(t => _loggingIn.Contains(t.Name))) Follow(t);
        var known = Tailnets.Where(t => t.State == TailscaleState.Running).SelectMany(t => t.Peers.Select(p => (t.Name, p.Id))).ToHashSet();
        foreach (var gone in _pings.Keys.Where(k => !known.Contains(k)).ToList())
        {
            _pings[gone].Stop.Cancel();
            _pings.Remove(gone);
        }
        Settle();
        Changed?.Invoke();
    }

    private void Put(TailscaleStatus status)
    {
        Tailnets = [.. Tailnets.Where(t => t.Name != status.Name), status];
        Changed?.Invoke();
    }

    /// <summary>Adds a Tailscale endpoint, which needs nothing filled in. Null when it failed, which the window says.</summary>
    public async Task<string?> AddTailscale()
    {
        var editor = EndpointEditor.New(_store, EndpointAddition.Tailscale);
        // The kernel says that it needs a login before the write returns.
        _asked.Add(editor.Draft.Name);
        if (await editor.Save()) return editor.Draft.Name;
        _asked.Remove(editor.Draft.Name);
        _store.SetError(L.F("CouldNotAddTailscale", editor.Error));
        return null;
    }

    // Logging in

    /// <summary>Whether the user asked here for this endpoint's login, and it has not run since.</summary>
    public bool LoginAsked(string name) => _asked.Contains(name);

    /// <summary>The login asked for here is given up: no page opens for it any more.</summary>
    internal void Forget(string name)
    {
        _loggingIn.Remove(name);
        _asked.Remove(name);
    }

    /// <summary>Asks for a login page, now or once a new endpoint waits for it, and says where it is.</summary>
    public async Task LogIn(string name)
    {
        _loggingIn.Add(name);
        _asked.Add(name);
        if (Tailnet(name) is not { State: TailscaleState.NeedsLogin } t) return;
        if (t.LoginUrl is null) await _store.Perform(L.Get("SignInFailed"), async () => Put(await _store.Connection.Call(Methods.TailscaleLogin, new TailscaleLogin { Name = name }, TimeSpan.FromSeconds(60))));
        if (Tailnet(name) is { } now) Follow(now, asked: true);
    }

    /// <summary>
    /// Has the endpoint that waits for its first login remembered past the app's end. Closing the
    /// app is not turning back, as the login may go on in the browser; the one it was closed at
    /// goes once the kernel says that nobody logged in.
    /// </summary>
    /// <param name="left">What was remembered last.</param>
    public void Remember(string? left, Action<string?> remember)
    {
        (_left, _remember) = (left, remember);
        Settle();
    }

    internal void Joining(string? name)
    {
        _joining = name;
        _remember(_joining ?? _left);
    }

    /// <summary>The kernel's word on the endpoint left behind may come before the configuration that has it, or after.</summary>
    private async void Settle()
    {
        if (_left is not { } name || !_store.Status.IsOpen || _store.Config is null) return;
        bool there = _store.Summary.Find(name) is { Type: EndpointKind.Tailscale };
        if (there && Tailnet(name)?.State is null or TailscaleState.Unknown or TailscaleState.Starting) return;
        _left = null;
        // What cannot be taken out now is tried again when the app opens anew.
        if (there && Tailnet(name) is { State: TailscaleState.NeedsLogin, LoginLapsed: not true } && await TakeOut(name) is not null) return;
        _remember(_joining);
    }

    /// <summary>Takes out an endpoint nobody logged in to.</summary>
    /// <returns>Why it is still there, or null.</returns>
    internal async Task<string?> TakeOut(string name)
    {
        string? error = null;
        // What was just added may still be on its way into the configuration in use.
        for (int i = 0; i < 3 && _store.Summary.Find(name) is { } endpoint; i++)
        {
            var removal = new EndpointRemoval(_store, endpoint);
            await removal.Check();
            if (await removal.Remove()) return null;
            error = removal.Error;
            await _store.LoadConfig();
        }
        return _store.Summary.Find(name) is null ? null : error;
    }

    private void Follow(TailscaleStatus t, bool asked = false)
    {
        if (t.State is TailscaleState.Running or TailscaleState.NeedsApproval) _loggingIn.Remove(t.Name);
        else if (t is { State: TailscaleState.NeedsLogin, LoginUrl: { } url })
        {
            _loggingIn.Remove(t.Name);
            LoginPage?.Invoke(url);
        }
        else if (t.State == TailscaleState.NeedsLogin && !asked) _ = LogIn(t.Name);
    }

    // The exit node

    public Task ChooseExit(TailscalePeer? peer, TailscaleStatus status) => SetExit(ExitNodes.Choose(peer, status));
    public Task RestoreExit(TailscaleStatus status) => SetExit(new() { Name = status.Name });
    private Task SetExit(TailscaleSetExitNode request) => _store.Perform(L.Get("CouldNotChangeExitNode"), async () => Put(await _store.Connection.Call(Methods.TailscaleSetExitNode, request)));

    // Probing

    public PeerPing? Ping(string endpoint, TailscalePeer peer) => _pings.TryGetValue((endpoint, peer.Id), out var p) ? p.Ping : null;

    public async Task Probe(string endpoint, TailscalePeer peer, TimeSpan? pause = null)
    {
        var key = (endpoint, peer.Id);
        if (_pings.GetValueOrDefault(key).Ping is { Running: true }) return;
        var stop = new CancellationTokenSource();
        var run = new PeerPing { Running = true };
        bool Show()
        {
            // Stopped, or the device is gone.
            if (stop.IsCancellationRequested) return false;
            _pings[key] = (run, stop);
            Changed?.Invoke();
            return true;
        }
        Show();
        for (int i = 1; i <= PeerPing.Limit; i++)
        {
            TailscalePingResult? answer = null;
            try
            {
                answer = await _store.Connection.Call(Methods.TailscalePing, new TailscalePing { Name = endpoint, Peer = peer.Name });
            }
            // The kernel reports a probe without an answer as a refused request.
            catch (RpcException e) when (e.Code == ErrorCode.InvalidParams && (e.Message.Contains("no answer from ") || e.Message.Contains("timed out"))) { }
            catch (Exception e) when (e is RpcException or JsonException or IOException)
            {
                run = run with { Running = false, Failure = ReasonText.Of(e) };
                Show();
                return;
            }
            bool last = answer?.DirectAddress is not null || i == PeerPing.Limit;
            run = run with { Samples = [.. run.Samples, answer], Running = !last, AtMs = Clock.Now };
            if (!Show() || last) return;
            if (answer is not null) await Task.Delay(pause ?? TimeSpan.FromSeconds(1));
        }
    }

    public void StopProbe(string endpoint, TailscalePeer peer)
    {
        if (!_pings.TryGetValue((endpoint, peer.Id), out var p)) return;
        p.Stop.Cancel();
        _pings[(endpoint, peer.Id)] = (p.Ping with { Running = false }, p.Stop);
        Changed?.Invoke();
    }
}

/// <summary>
/// Tailscale as somebody who may not know it adds it: nothing is written until the login is asked
/// for, and what was added for it is taken out again when they go away without one.
/// </summary>
/// <param name="existing">The endpoint there already, for one that only lacks its login.</param>
public sealed class TailscaleJoin(EndpointsModel model, string? existing = null)
{
    private bool _added, _left;
    private Task _work = Task.CompletedTask;

    /// <summary>The endpoint, once there is one.</summary>
    public string? Name { get; private set; } = existing;
    public bool Busy { get; private set; }
    public TailscaleState? State => Name is { } name ? model.Tailnet(name)?.State : null;
    /// <summary>Somebody has logged in; whether the device is let in is up to the tailnet.</summary>
    public bool Done => State is TailscaleState.Running or TailscaleState.NeedsApproval;

    /// <summary>Adds the endpoint if there is none and opens its login page.</summary>
    public Task LogIn() => Busy || _left ? _work : _work = Run();

    private async Task Run()
    {
        Busy = true;
        try
        {
            if (Name is null)
            {
                Name = await model.AddTailscale();
                _added = Name is not null;
                if (_added) model.Joining(Name);
            }
            if (Name is { } name && !_left) await model.LogIn(name);
        }
        finally
        {
            Busy = false;
        }
    }

    /// <summary>The user is done here. Whether the endpoint is there to use.</summary>
    public async Task<bool> Leave()
    {
        _left = true;
        await _work;
        if (!_added || Name is not { } name) return Done;
        if (!Done)
        {
            model.Forget(name);
            // The login may have come through just now.
            await model.Refresh();
        }
        string? error = Done ? null : await model.TakeOut(name);
        if (error is null)
        {
            model.Joining(null);
            return Done;
        }
        model.Store.SetError(L.F("ActionFailure", Words.Text(TextTable.Message, "endpoint_remove", new Dictionary<string, string> { ["type"] = "Tailscale", ["endpoint"] = name }).TrimEnd('？'), error));
        return false;
    }
}

/// <summary>An endpoint's form: saved to the configuration and to this device, each only when its part changed.</summary>
public sealed class EndpointEditor
{
    private readonly KernelStore _store;
    private readonly string? _path;
    private JsonObject _entry, _identity;
    private readonly string _start;
    private Dictionary<string, bool> _startMember;

    public EndpointDraft Draft { get; private set; }
    public bool IsNew { get; private set; }
    public bool Busy { get; private set; }
    public string? Error { get; set; }
    /// <summary>What a wg-quick file had and the form has no place for.</summary>
    public IReadOnlyList<string> Ignored { get; private set; } = [];
    /// <summary>The other device's, in a followed configuration: only what is this device's can be set.</summary>
    public bool Theirs { get; }
    /// <summary>A new Tailscale endpoint on one's own control server, asked for before the login.</summary>
    public bool OwnServer { get; private init; }
    /// <summary>
    /// The groups of a followed configuration, and whether each takes this endpoint added here:
    /// the rules are the other device's, so this is how traffic gets to it.
    /// </summary>
    public Dictionary<string, bool> MemberOf { get; } = [];

    /// <param name="idle">Added here to a followed configuration, without effect.</param>
    private EndpointEditor(KernelStore store, EndpointDraft draft, bool isNew, bool idle = false)
    {
        (_store, Draft, IsNew, _path) = (store, draft, isNew, store.Config?.File.Path);
        (_entry, _identity) = (draft.Entry, isNew ? [] : draft.Identity);
        _start = Print(draft);
        Theirs = !isNew && !idle && !store.Editable(draft.Name);
        if (store.Followed && !Theirs) MemberOf = FollowedFile.MemberOf(isNew ? null : draft.Name, "members", store.Config!.File.Config, store.Summary.Config);
        _startMember = new(MemberOf);
    }

    public static EndpointEditor Of(KernelStore store, Component endpoint, bool idle = false) =>
        new(store, new(endpoint.Type, endpoint.Name, FieldText.Object(endpoint.Value), DeviceShape.Identity(store.Device?.Settings, endpoint.Name)), isNew: false, idle);

    /// <summary>The endpoint added here to a followed configuration by this name, in effect or not.</summary>
    public static Component? Added(KernelStore store, string name) =>
        store.Followed && ComponentChange.Find(store.Config!.File.Config, "endpoints", name) is { } own ? new(name, DeviceShape.Text(own, "type") ?? "", Role.Endpoint, own) : null;

    public static EndpointEditor New(KernelStore store, EndpointAddition addition)
    {
        string type = addition == EndpointAddition.WireGuard ? EndpointKind.WireGuard : EndpointKind.Tailscale;
        var draft = new EndpointDraft(type, EndpointKind.Unique(EndpointKind.BaseName(type), Names(store)));
        if (draft.HasPeers)
        {
            draft.Device["private_key"] = WireGuardKey.Generate();
            draft.Peers.Add(new([]));
        }
        // As in the official apps; the kernel's own default is the command line's.
        else draft.Shared["accept_routes"] = true;
        return new(store, draft, isNew: true) { OwnServer = addition == EndpointAddition.TailscaleOwnServer };
    }

    private static HashSet<string> Names(KernelStore store) => [.. store.Taken, .. store.Summary.Components.Select(c => c.Name)];
    private static string Print(EndpointDraft d) => d.Name + d.Entry.ToJsonString() + d.Identity.ToJsonString();

    /// <summary>Whether something was typed that closing would lose.</summary>
    public bool Touched => Print(Draft) != _start || Joins;
    private bool Joins => MemberOf.Any(m => _startMember[m.Key] != m.Value);
    public string? Problem => OwnServer && FieldText.Text(Draft.Shared["control_url"]).Trim().Length == 0 ? L.Get("EnterTheServerAddress") : Draft.Problem(Names(_store), IsNew);
    public bool Ready => !Busy && Problem is null && (IsNew || Touched);

    /// <param name="file">The name of the file the text is from, if it is from one.</param>
    public void Load(string text, string? file)
    {
        var conf = WireGuardConf.Parse(text);
        string name = file is not null && EndpointKind.FromFile(file) is { } given ? EndpointKind.Unique(given, Names(_store)) : Draft.Name;
        Draft = new(Draft.Type, name, conf.Shared, conf.Device);
        Draft.Peers.AddRange(conf.Peers);
        Ignored = conf.Ignored;
    }

    public async Task<bool> Save()
    {
        if (!Ready) return false;
        (Busy, Error) = (true, null);
        Draft.Name = Draft.Name.Trim();
        string name = Draft.Name;
        JsonObject entry = Draft.Entry, identity = Draft.Identity;
        bool written = false;
        try
        {
            bool changed = IsNew || !JsonNode.DeepEquals(entry, _entry);
            if (changed || Joins)
            {
                var view = await _store.Connection.Call(Methods.ConfigGet);
                var there = DeviceShape.List(_store.Followed && !IsNew ? view.File.Config : view.Config, "endpoints").Where(e => DeviceShape.Text(e, "name") == name).Select(e => (JsonElement?)e).FirstOrDefault();
                // The file was changed under the form: writing would undo that.
                if (view.File.Path != _path) Error = L.Get("ConfigurationSwitchedReopenBeforeEditing");
                else if (IsNew ? there is not null || DeviceShape.List(view.File.Config, "nodes").Concat(DeviceShape.List(view.File.Config, "groups")).Any(c => DeviceShape.Text(c, "name") == name)
                    : !JsonNode.DeepEquals(FieldText.Object(there), _entry)) Error = IsNew ? L.F("AlreadyExists", name) : L.Get("EndpointChangedReopenBeforeEditing");
                if (Error is not null) return false;
                var ops = new JsonArray();
                if (changed) ops.Add(ComponentChange.Op("upsert", "endpoints", name, entry));
                foreach (var op in FollowedFile.Into(view.File.Config, "members", [name], MemberOf)) ops.Add(op);
                await _store.Connection.Call(Methods.ConfigWrite, new WritePatch { Actor = KernelStore.Actor, BaseGeneration = view.Generation, BasePath = _path, Patch = ops.ToJsonString() });
                // Another try after a failure below writes only the device's part.
                (_entry, IsNew, written, _startMember) = (entry, false, true, new(MemberOf));
            }
            if (!JsonNode.DeepEquals(identity, _identity))
            {
                var device = await _store.Connection.Call(Methods.DeviceGet);
                await _store.Connection.Call(Methods.DeviceSet, new DeviceUpdate { BaseGeneration = device.Generation, Changes = DeviceShape.SetIdentity(name, identity) });
                _identity = identity;
            }
            return true;
        }
        catch (Exception e) when (e is RpcException or JsonException or IOException)
        {
            Error = (written ? L.Get("EndpointSavedButLocalSettingsWereNot") : "") + ReasonText.Of(e);
            return false;
        }
        finally
        {
            Busy = false;
            await _store.LoadConfig();
        }
    }
}

/// <summary>Removing an endpoint: what stands in the way, or how many connections use it, then the change exactly as it was checked.</summary>
public sealed class EndpointRemoval(KernelStore store, Component endpoint)
{
    private readonly string? _path = store.Config?.File.Path;
    private WritePatch? _write;

    public Component Endpoint => endpoint;
    public ulong? AffectedFlows { get; private set; }
    public string? Error { get; private set; }

    public async Task Check()
    {
        (_write, AffectedFlows, Error) = (null, null, null);
        try
        {
            var view = await store.Connection.Call(Methods.ConfigGet);
            if ((Error = Obstacle(view)) is not null) return;
            string patch = new JsonArray(ComponentChange.Op("remove", "endpoints", endpoint.Name)).ToJsonString();
            var plan = await store.Connection.Call(Methods.ConfigPlan, new PlanRequest.Patch { PatchValue = patch, Target = PlanTarget.Write });
            if (plan.BaseGeneration != view.Generation) Error = L.Get("ConfigurationWasJustUpdated");
            else if (plan.Invalidated.Count > 0) Error = L.Get("UsedByATemporaryChange");
            else
            {
                _write = new() { Actor = KernelStore.Actor, BaseGeneration = plan.BaseGeneration, BasePath = _path, ConnectionPolicy = ConnectionPolicy.Preserve, Patch = patch };
                AffectedFlows = plan.AffectedFlows;
            }
        }
        catch (Exception e) when (e is RpcException or JsonException or IOException)
        {
            Error = ReasonText.Of(e);
        }
    }

    private string? Obstacle(ConfigView view)
    {
        if (view.ManagedSections?.Contains("endpoints") == true) return L.Get("EndpointIsProvidedByASubscription");
        if (view.File is not { FromFile: true, Path: { } path } || path != _path) return L.Get("ConfigurationSwitched");
        // In a followed configuration the kernel takes it out of the groups it was added to.
        bool followed = FollowedFile.Follows(view.File.Config);
        foreach (var config in followed ? [view.File.Config] : new[] { view.Config, view.File.Config })
        {
            if (!DeviceShape.List(config, "endpoints").Any(e => JsonElement.DeepEquals(e, endpoint.Value))) return L.Get("EndpointChangedOrHasTemporaryChanges");
            var uses = followed ? [.. ComponentChange.Uses(endpoint.Name, config, store.Catalog)]
                : DeviceShape.List(config, "groups").Where(g => DeviceShape.List(g, "members").Any(m => m.GetString() == endpoint.Name)).Select(g => L.F("NamedGroup", DeviceShape.Text(g, "name")))
                    .Concat(ComponentChange.Uses(endpoint.Name, config, store.Catalog)).ToList();
            if (uses.Count > 0) return L.Get("StillInUseBy") + string.Join(L.Get("ListSeparator"), uses);
        }
        return null;
    }

    public async Task<bool> Remove()
    {
        if (_write is not { } write) return false;
        _write = null;
        try
        {
            await store.Connection.Call(Methods.ConfigWrite, write);
            await store.LoadConfig();
            return true;
        }
        catch (Exception e) when (e is RpcException or JsonException or IOException)
        {
            (AffectedFlows, Error) = (null, ReasonText.Of(e));
            return false;
        }
    }
}
