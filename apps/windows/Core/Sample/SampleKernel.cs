using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Threading.Channels;
using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// A kernel that answers from recorded data (`apps/fixtures/sample`, the macOS client's
/// sample): for screenshots, tests and working on the app. Names and addresses are
/// placeholders. It changes its own state as the calls ask, and makes up a second of traffic
/// every second.
/// </summary>
public sealed partial class SampleKernel : IKernelConnection
{
    /// <summary>When the answers were recorded, and the time zone they were recorded in.</summary>
    public const ulong RecordedAtMs = 1_797_560_460_000;
    public static readonly TimeZoneInfo Zone = TimeZoneInfo.CreateCustomTimeZone("sample", TimeSpan.FromHours(8), "sample", "sample");

    /// <summary>The home page's states: which answers replace the usual ones.</summary>
    public static readonly string[] Scenes = ["direct", "edge", "fresh", "global", "levels", "local", "unnamed"];
    /// <summary>The scene of endpoints that wait for the user: a login, and keys.</summary>
    public const string Setup = "setup";
    /// <summary>The scene of a configuration a provider supplies.</summary>
    public const string Managed = "managed";
    /// <summary>The scene before the first installation: nothing answers.</summary>
    public const string Absent = "absent";
    /// <summary>The scene after a coding agent changed a rule.</summary>
    public const string Agent = "agent";
    /// <summary>The scene of a configuration that follows another computer's; with `-refused` its newest version cannot be used.</summary>
    public const string Followed = "followed";
    /// <summary>The scene of a kernel that was only just installed: it connects everything directly. With `-absent` it is still to be installed; with `-dead` no node will answer.</summary>
    public const string First = "first";
    /// <summary>The scene of paired devices that may look at this computer, while one does; with `-lately` it just stopped.</summary>
    public const string Looked = "looked";
    /// <summary>The scene of three subscriptions, one of which is refused; with `-refused` there is only that one.</summary>
    public const string Sources = "sources";
    /// <summary>The scene in which lines of the log and connections go on coming and going, with as many lines kept as there can be.</summary>
    public const string Busy = "busy";
    /// <summary>The scenes of a newer version of the app, which is here; with `-next` it is found when somebody looks, with `-failed` it could not be put in place, with `-open` there is no service to do that.</summary>
    public const string Newer = "update";
    /// <summary>The scenes of the insight: which day the usual one stands in for.</summary>
    public static readonly string[] Days = SampleDay.Scenes;

    private readonly Channel<KernelSignal> _signals = Channel.CreateUnbounded<KernelSignal>();
    private readonly Lock _lock = new();
    private readonly JsonObject _answers = Load("kernel");
    private readonly SampleDay _day;
    private readonly bool _live;
    private readonly string _scene;
    /// <summary>What the log of the busy scene repeats; empty in the others.</summary>
    private readonly IReadOnlyList<JsonNode> _said = [];
    /// <summary>Somebody is there who reads a pairing code a moment after it shows.</summary>
    private readonly bool _reads;
    /// <summary>The subscriptions of the configurations not in use are refused.</summary>
    private readonly bool _refuses;
    private IReadOnlySet<EventKind> _kinds = new HashSet<EventKind>();
    private CancellationTokenSource? _running;
    private bool _there;
    private ulong _logSeq = 100_000;

    /// <summary>Problems to tell of instead of the day's.</summary>
    public IReadOnlyList<InsightProblem>? Told { get; set; }

    /// <summary>What earlier versions held, by generation.</summary>
    private readonly Dictionary<ulong, JsonNode> _versions = [];

    /// <param name="scene">One of <see cref="Scenes"/>.</param>
    /// <param name="live">Makes up traffic every second and takes a moment to answer tests; off in tests.</param>
    /// <summary>The configuration of the newest version in the history.</summary>
    private JsonNode _applied;

    public SampleKernel(string? scene = null, bool live = true)
    {
        (_live, _scene) = (live, scene ?? "");
        Clock.Set(RecordedAtMs, Zone);
        if (scene == Setup) SampleEndpoints.Wait(_answers);
        else if (scene == Drop) FillInbox();
        else if (scene is not null and not Managed and not Absent and not Agent and not Busy && !scene.StartsWith(Looked, StringComparison.Ordinal) && !scene.StartsWith(Newer, StringComparison.Ordinal) && !scene.StartsWith(SampleRules.Scene, StringComparison.Ordinal) && !scene.StartsWith(First, StringComparison.Ordinal) && !scene.StartsWith(Followed, StringComparison.Ordinal) && !scene.StartsWith(Sources, StringComparison.Ordinal) && !Days.Contains(scene)) Replace(Load("home-" + scene), _ => true);
        if (scene != Setup) SampleEndpoints.Fill(_answers);
        SampleConfig.Fill(_answers);
        Profile("机场A")[TextKey] = SampleConfig.Address("https://sub.example.com/clash?token=REPLACE_ME");
        if (scene == Managed)
        {
            SampleConfig.Supply(_answers);
            Profile("日常")["source"] = "https://sub.example.com/config?token=REPLACE_ME";
        }
        if (scene?.StartsWith(First, StringComparison.Ordinal) == true) Begin(dead: scene.EndsWith("-dead", StringComparison.Ordinal));
        SampleLinks.Fill(_answers);
        if (scene?.StartsWith(Followed, StringComparison.Ordinal) == true) SampleLinks.Follow(_answers, scene.EndsWith("-refused", StringComparison.Ordinal));
        _refuses = scene?.StartsWith(Sources, StringComparison.Ordinal) == true;
        if (_refuses) SampleConfig.Refuse(_answers, several: scene == Sources);
        if (scene?.StartsWith(SampleRules.Scene, StringComparison.Ordinal) == true) SampleRules.Fill(_answers, scene);
        if (scene?.StartsWith(Newer, StringComparison.Ordinal) == true) SampleUpdate.Fill(_answers, scene);
        _reads = live && scene == Looked;
        if (scene?.StartsWith(Looked, StringComparison.Ordinal) == true) SampleLinks.Look(_answers, lately: scene != Looked);
        _applied = Effective.DeepClone();
        _filed = FileText;
        if (Profiles.Any(p => FieldText.Text(p!["name"]) == "测试")) Remember("测试", 9, """[{"op":"set","section":"final","value":"direct"}]""", """[{"op":"remove","section":"rule_sets","name":"ads"}]""", """[{"op":"upsert","section":"nodes","name":"sg-naive","value":{"name":"sg-naive","type":"naive","server":"sg.example.com:443"}}]""");
        if (ConfigText.Parse(_filed) is { } own && DeviceShape.List(own, "nodes").Any())
            Remember(Current, Generation, """[{"op":"upsert","section":"nodes","name":"tokyo-naive","value":{"name":"tokyo-naive","type":"naive","server":"tokyo1.example.com:443"}}]""", """[{"op":"remove","section":"nodes","name":"hk-ss"}]""", """[{"op":"set","section":"final","value":"direct"}]""");
        _there = Installed(scene);
        if (scene == Agent) AgentChanged();
        // The home page's scenes are of a day without trouble.
        bool usual = scene is null or Busy || scene.StartsWith(Newer, StringComparison.Ordinal) || Days.Contains(scene);
        _day = new(!usual ? "calm" : scene == Busy ? "many" : scene?.StartsWith(Newer, StringComparison.Ordinal) == true ? null : scene);
        _day.Fill(_answers, usual);
        if (scene != Busy) return;
        _said = [.. _answers["logs.read"]!["entries"]!.AsArray().Select(e => e!.DeepClone())];
        _answers["logs.read"]!["entries"] = new JsonArray();
        for (int i = 0; i < LogsModel.Most; i++) Say(RecordedAtMs - (ulong)(LogsModel.Most - i) * 700);
    }

    /// <summary>Only the configuration a kernel starts with when it was given none.</summary>
    private void Begin(bool dead)
    {
        var file = _answers["config.get"]!["file"]!;
        (file["config"], file["text"], file["profile"]) = (JsonNode.Parse(ServiceModel.EmptyConfig), ServiceModel.EmptyConfig, ImportPlan.First);
        _answers["config.get"]!["config"] = file["config"]!.DeepClone();
        _answers["config.get"]!["overlays"] = new JsonArray();
        foreach (string list in new[] { "overlay.list", "subscription.list", "rule_set.list" }) _answers[list] = new JsonArray();
        _answers["profile.list"] = new JsonArray(new JsonObject { ["name"] = ImportPlan.First, ["current"] = true, ["startup"] = true, ["modified_at_ms"] = Clock.Now });
        (_answers["state.get"]!["groups"], _answers["state.get"]!["components"]) = (new JsonObject(), new JsonArray());
        foreach (string side in new[] { "desired", "actual" }) (_answers["capture.get"]![side]!["system_proxy"], _answers["capture.get"]![side]!["tun"]) = (false, false);
        foreach (string own in new[] { "endpoints", "proxy" }) _answers["device.get"]!["settings"]!.AsObject().Remove(own);
        SampleConfig.Follow(_answers);
        if (!dead) return;
        foreach (string node in ComponentChange.Names(JsonSerializer.SerializeToElement(SampleConfig.Airport())))
            _answers["state.get"]!["latency"]![node] = Node(new LatencyResult { Outbound = node, TestedAtMs = Clock.Now, Url = "http://www.gstatic.com/generate_204", Error = new() { Kind = LatencyErrorKind.Timeout, Code = ReasonCode.LatencyTimeout, Message = "timeout" } });
    }

    /// <summary>Whether a scene has a kernel from its start.</summary>
    public static bool Installed(string? scene) => scene is not Absent and not First + "-absent";

    private static JsonObject Load(string name)
    {
        using var stream = typeof(SampleKernel).Assembly.GetManifestResourceStream($"sample/{name}.json")
            ?? throw new ArgumentException($"no sample {name}");
        return SampleSites.Name(JsonNode.Parse(stream)!.AsObject());
    }

    private void Replace(JsonObject answers, Func<string, bool> which)
    {
        foreach (var (name, answer) in answers.ToList())
            if (which(name)) _answers[name] = answer!.DeepClone();
    }

    public IAsyncEnumerable<KernelSignal> Signals => _signals.Reader.ReadAllAsync();

    /// <summary>Whether a kernel runs at all.</summary>
    public bool IsThere
    {
        get => _there;
        set
        {
            if (_there == value) return;
            _there = value;
            Stop();
            Start();
        }
    }

    public void Start()
    {
        if (_running is not null) return;
        if (!_there)
        {
            Signal(new KernelSignal.Status(new ConnectionStatus.Retrying(ConnectionStatus.Absent)));
            return;
        }
        _running = new();
        Signal(new KernelSignal.Status(new ConnectionStatus.Open()));
        Signal(new KernelSignal.Opened());
        if (_live) _ = Tick(_running.Token);
    }

    public void Stop()
    {
        _running?.Cancel();
        _running = null;
        Signal(new KernelSignal.Status(new ConnectionStatus.Stopped()));
    }

    public void Subscribe(IReadOnlySet<EventKind> kinds) => _kinds = kinds;

    private void Signal(KernelSignal signal) => _signals.Writer.TryWrite(signal);

    /// <summary>Sends an event as the daemon would.</summary>
    public void Push(Notice notice) => Signal(new KernelSignal.Update(new Update.Event { EventValue = notice }));

    private ulong Generation => _answers["daemon.info"]!["generation"]!.GetValue<ulong>();

    public async Task<R> Call<P, R>(RpcMethod<P, R> method, P parameters, TimeSpan? timeout = null, CancellationToken cancel = default)
    {
        if (_running is null) throw new RpcException(ErrorCode.Disconnected, ConnectionStatus.Absent);
        // The real kernel never answers on the caller's stack.
        await Task.Yield();
        if (parameters is LatencyTest test) await Test(test, cancel);
        JsonNode? answer;
        lock (_lock) answer = Answer(method.Name, parameters)?.DeepClone();
        return answer is null ? (R)(object?)null! : answer.Deserialize<R>(Wire.Options)!;
    }

    private JsonNode? Answer(string method, object? parameters)
    {
        if (parameters is InsightProblemsQuery && Told is { } told) return Node(new InsightProblems { AtMs = Clock.Now, Problems = told });
        if (_day.Answer(parameters) is { } answer) return answer;
        if (method.StartsWith("link.", StringComparison.Ordinal) || method.StartsWith("follow.", StringComparison.Ordinal))
        {
            var said = SampleLinks.Answer(_answers, method, parameters);
            if (parameters is FollowStart or ProfileName) Apply(HistorySource.FollowUpdate);
            else if (method is not ("link.status" or "follow.status" or "follow.update")) TellLinks();
            if (parameters is LinkPair && _reads) _ = Read();
            if (parameters is LinkTarget { Device: var closed } && (method == Methods.LinkDisallow.Name || method == Methods.LinkRemove.Name)) StopLooking(closed);
            return said;
        }
        if (method.StartsWith("update.", StringComparison.Ordinal) && _answers.ContainsKey(Methods.UpdateStatus.Name))
        {
            _ = GoOn(method, parameters as UpdateSettings);
            return method == Methods.UpdateInstall.Name ? new JsonObject() : _answers[Methods.UpdateStatus.Name];
        }
        // Versions are a configuration's own, in use or not.
        if (Meant(parameters) is { } named && (!Profile(named)["current"]!.GetValue<bool>() || method == Methods.ConfigHistory.Name || parameters is ConfigQuery { Generation: not null })) return AnswerFor(named, method, parameters);
        switch (parameters)
        {
            case TrafficQuery q:
                var history = _answers["traffic.history." + q.Resolution.Name()] ?? throw new RpcException(ErrorCode.Unsupported, method);
                return new JsonObject
                {
                    ["resolution"] = q.Resolution.Name(),
                    ["points"] = Where(history["points"]!, p => Time(p, "time_ms") >= (q.SinceMs ?? 0)),
                };
            case ConfigQuery q: return Page(q);
            case FlowPage page: return SampleRules.Route(_answers, Flows(page), Generation);
            case CloseFlows close: return Close(close);
            case Selection s: return Select(s);
            case Mode m: return SetMode(m.ModeValue);
            case CaptureUpdate update: return SetCapture(update);
            case Standby standby: return SetStandby(standby.StandbyValue);
            case NetworkNaming naming: return Name(naming);
            case LogQuery log: return Logs(log);
            case SetLogLevel level: return SetLogLevel(level);
            case DeviceUpdate device: return SetDevice(device);
            case ProfileSelection profile: return SwitchProfile(profile.Name);
            case NewProfile profile: return CreateProfile(profile);
            case RenameProfile rename: return RenameProfile(rename);
            case ProfileName name when method == Methods.ProfileDelete.Name: return DeleteProfile(name.Name);
            case ProfileName name when method == Methods.ProfileRead.Name: return ProfileText(name.Name);
            case NewOverlay overlay: return AddOverlay(overlay);
            case WritePatch { Patch: { } patch } write:
                foreach (ulong id in write.ReplacesOverlays ?? []) EndOverlay(id);
                WriteOwn(_answers, Profile(Current), patch);
                Supplied();
                return Apply(HistorySource.Write);
            case WritePatch { Config: { } text } write:
                if (write.BaseSha256 is { } digest && digest != ConfigText.Digest(_answers["config.get"]!["file"]!["text"]!.GetValue<string>())) throw new RpcException(ErrorCode.FileChanged, "file changed", ReasonCode.RpcFileChanged);
                ReplaceOwn(_answers, text);
                Supplied();
                return Apply(HistorySource.Write);
            case WriteProfile write:
                SampleConfig.Read(write.Config);
                Profile(write.Name)[TextKey] = write.Config;
                return new JsonObject();
            case Takeover taking:
                foreach (ulong id in taking.ReplacesOverlays ?? []) EndOverlay(id);
                SampleConfig.TakeOver(_answers, taking.Patch);
                Supplied();
                return Apply(HistorySource.Takeover);
            case HandBack:
                SampleConfig.HandBack(_answers, Provider(Profiles.First(p => p!["current"]!.GetValue<bool>())!));
                Supplied();
                return Apply(HistorySource.HandBack);
            case SubscriptionUpdate { Name: var updated }:
                var source = _answers["subscription.list"]!.AsArray().FirstOrDefault(s => FieldText.Text(s!["name"]) == updated) ?? throw new RpcException(ErrorCode.NotFound, updated);
                source["checked_ms"] = Clock.Now;
                return source;
            case SubscriptionPreview preview: return SampleConfig.Clean(preview.Process);
            case PlanRequest when method == Methods.RoutePreview.Name:
                _answers[method]!["base_generation"] = Generation;
                return _answers[method];
            case PlanRequest.Config { BaseDir: not null, Target: PlanTarget.Write }: throw new RpcException(ErrorCode.InvalidParams, "base_dir does not apply to target write", ReasonCode.RpcInvalidParams);
            case PlanRequest.Config { ConfigValue: var text }:
                SampleConfig.Read(text);
                return Plan();
            case Explain.Destination where: return SampleRoute.Explain(where.DestinationValue, _answers["state.get"]!, Effective, where.Resolve == true);
            case DiagnoseRequest at: return Node(new Diagnosis
            {
                Generation = Generation, Network = at.Network, Target = at.Target, Capture = new() { Assumptions = [], ElapsedMs = 0 }, Dns = new() { Assumptions = [], ElapsedMs = 4 }, Route = new() { Assumptions = [], ElapsedMs = 0 },
                // The one that fails in the sample's day.
                Probe = at.Target.StartsWith("github.com", StringComparison.Ordinal)
                    ? new() { Assumptions = [], ElapsedMs = 10_000, Failure = new() { Class = DiagnoseFailureClass.ConnectNode, Code = ReasonCode.OutboundTimeout, Message = "timeout" } }
                    : new() { Assumptions = [], ElapsedMs = 236, Result = new() { TcpConnected = true, TlsHandshake = true, Way = _day.Exit(at.Target) is var way && way != "direct" ? Probed(way, (InsightLeg.Dns, 4), (InsightLeg.Node, 74), (InsightLeg.Site, 120), (InsightLeg.Processing, 38)) : Probed(way, (InsightLeg.Dns, 4), (InsightLeg.Site, 24), (InsightLeg.Processing, 26)) } },
                Events = new() { Assumptions = [], ElapsedMs = 0 },
            });
            case RuleSetUpdate update: return UpdateSets(update.Names);
            case RemoveOverlay overlay: return RemoveOverlay(overlay.Id);
            case PlanRequest { Target: PlanTarget.Takeover }: return TakeoverPlan(_answers);
            case PlanRequest: return Plan();
            case TaildropQuery query: return Node(_inbox.Where(f => query.Name is null || f.Name == query.Name).ToArray());
            case TaildropDelete delete: Take(delete.Name, delete.Filename); return new JsonObject();
            case TaildropCancel cancel:
                if (!_sending.Remove((cancel.Name!, cancel.Id), out var stopped)) throw new RpcException(ErrorCode.NotFound, method);
                Report(stopped with { State = TaildropSendState.Canceled });
                return new JsonObject();
            case TailscaleLogin login: return SampleEndpoints.LogIn(_answers, login.Name);
            case TailscaleSetExitNode exit: return SampleEndpoints.SetExit(_answers, exit);
            case TailscalePing ping: return SampleEndpoints.Ping(_answers, ping);
            case Rollback back:
                SampleConfig.Replace(_answers, (Kept(Current, back.Generation) ?? throw new RpcException(ErrorCode.NotFound, $"generation {back.Generation}")).Text);
                Supplied();
                return Apply(HistorySource.Rollback);
            case Control.Apply: return Apply(HistorySource.Apply);
            case SubscriptionParse list: return ParseNodes(list.Text);
            // An address that says so is of a subscription that ran out.
            case ConfigImportInput { Url: { } url } when url.Contains("expired", StringComparison.Ordinal):
                var read = _answers[method]!.DeepClone();
                read["userinfo"] = Node(SampleConfig.Plan(-9));
                return read;
        }
        if (parameters is AgentChangeId undo && method == Methods.AgentUndo.Name) return UndoAgent(undo.Id);
        if (method == Methods.AgentChanges.Name) return _answers[method] ?? new JsonArray();
        if (method == Methods.ConfigSchema.Name) return Load("schema");
        if (method == Methods.StandbyGet.Name) return new JsonObject { ["standby"] = _answers["daemon.info"]!["standby"]?.DeepClone() ?? false };
        if (method == Methods.ManagedStatus.Name) return _answers[method];
        return _answers[method] ?? throw new RpcException(ErrorCode.Unsupported, $"the sample has no {method}");
    }

    /// <summary>Goes on with the newer version, as far as the kernel does on that call.</summary>
    private async Task GoOn(string method, UpdateSettings? settings)
    {
        foreach (var (after, next) in SampleUpdate.Steps(_answers, _scene, method, settings))
        {
            // In a test there is nobody to watch it.
            if (after > TimeSpan.Zero && _live) await Task.Delay(after);
            AppUpdate told;
            lock (_lock)
            {
                next();
                told = _answers[Methods.UpdateStatus.Name].Deserialize<AppUpdate>(Wire.Options)!;
            }
            Push(new Notice.UpdateChanged { Generation = Generation, Data = told });
        }
    }

    private static ulong Time(JsonNode? node, string name) => node?[name]?.GetValue<ulong>() ?? 0;
    private static JsonArray Where(JsonNode list, Func<JsonNode, bool> keep) => new([.. list.AsArray().Where(x => keep(x!)).Select(x => x!.DeepClone())]);
    private static JsonNode? Node<T>(T value) => JsonSerializer.SerializeToNode(value, Wire.Options);
    private JsonObject Applied() => new() { ["generation"] = Generation };

    /// <summary>Which configuration a request names, when it does.</summary>
    private static string? Meant(object? parameters) => parameters switch
    {
        ConfigQuery q => q.Profile, ProfileQuery q => q.Profile, PlanRequest q => q.Profile, WritePatch q => q.Profile, Takeover q => q.Profile, HandBack q => q.Profile, SubscriptionUpdate q => q.Profile, Rollback q => q.Profile, _ => null,
    };

    private const string RevisionKey = "sample_generation";

    /// <summary>What there is of a configuration that is not in use: its file and what that comes to, and nothing that runs.</summary>
    private JsonObject Other(string name)
    {
        string text = ProfileText(name).GetValue<string>();
        var file = SampleConfig.Read(text);
        var answers = new JsonObject
        {
            ["config.get"] = new JsonObject
            {
                ["generation"] = Time(Profile(name), RevisionKey) + 1, ["overlays"] = new JsonArray(), ["config"] = file.DeepClone(),
                ["file"] = new JsonObject { ["config"] = file, ["text"] = text, ["from_file"] = true, ["profile"] = name, ["path"] = $"/etc/rivulet/{name}.jsonc" },
            },
            ["state.get"] = new JsonObject { ["selectors"] = new JsonObject(), ["groups"] = new JsonObject() },
            ["overlay.list"] = new JsonArray(),
        };
        SampleConfig.Settle(answers);
        return answers;
    }

    /// <summary>What the file of each configuration held before, oldest first. Changes of what runs are not among them.</summary>
    private readonly Dictionary<string, List<(HistoryEntry Entry, string Text)>> _kept = [];
    /// <summary>The file in use as it was when it was last kept.</summary>
    private string _filed;

    private string FileText => _answers["config.get"]!["file"]!["text"]!.GetValue<string>();
    private string Current => _answers["config.get"]!["file"]!["profile"]!.GetValue<string>();

    private (HistoryEntry Entry, string Text)? Kept(string name, ulong generation) => _kept.GetValueOrDefault(name)?.Where(v => v.Entry.Generation == generation).Select(v => ((HistoryEntry, string)?)v).FirstOrDefault();

    /// <summary>Another version of one, after the one it was found as. It comes after everything that ran, too.</summary>
    private void Record(string name, string was, string now, HistorySource source)
    {
        var p = Profile(name).AsObject();
        if (!_kept.TryGetValue(name, out var versions)) _kept[name] = versions = [];
        void Add(string before, string text, HistorySource? made)
        {
            // The first is what it had already, 1.
            if (versions.Count > 0) p[RevisionKey] = Math.Max(Time(p, RevisionKey) + 1, Generation);
            var entry = SampleConfig.Version(SampleConfig.Read(before), SampleConfig.Read(text), Time(p, RevisionKey) + 1, made ?? HistorySource.Write, KernelStore.Actor).Deserialize<HistoryEntry>(Wire.Options)!;
            versions.Add((made is null ? entry with { Source = null, Actor = null } : entry, text));
        }
        if (versions.Count == 0) Add(was, was, null);
        if (was != now) Add(was, now, source);
    }

    /// <summary>One that was changed a few times before it is looked at.</summary>
    /// <param name="newest">The number of what it is now.</param>
    /// <param name="before">What makes each version the one before it, the newest first.</param>
    private void Remember(string name, ulong newest, params string[] before)
    {
        List<string> texts = [ProfileText(name).GetValue<string>()];
        var config = SampleConfig.Read(texts[0]);
        foreach (string ops in before)
        {
            SampleConfig.Patch(config, JsonNode.Parse(ops)!);
            texts.Insert(0, SampleConfig.Text(config));
        }
        foreach (var (was, then) in texts.Zip(texts.Skip(1))) Record(name, was, then, HistorySource.Write);
        var versions = _kept[name];
        ulong[] ago = [21, 12, 9, 5];
        for (int i = 0; i < versions.Count; i++)
            versions[i] = (versions[i].Entry with { AppliedAtMs = Clock.Now - ago[i] * 86_400_000, Generation = newest - 2 * (ulong)(versions.Count - 1 - i) }, versions[i].Text);
        Profile(name)[RevisionKey] = newest - 1;
    }

    /// <summary>What there is to say of a subscription of a configuration that is not in use.</summary>
    private JsonNode Listed(JsonNode subscription)
    {
        var status = Node(new SubscriptionStatus { Name = FieldText.Text(subscription["name"]), Type = WireEnum<RuleSetType>.Parse(FieldText.Text(subscription["type"])), Nodes = 0, Skipped = [] })!;
        if (_refuses) SampleConfig.Refused(status);
        // What was downloaded of one is kept for every configuration that has it.
        else if (_answers["subscription.list"]!.AsArray().FirstOrDefault(s => FieldText.Text(s!["name"]) == FieldText.Text(subscription["name"])) is { } known) return known.DeepClone();
        return status;
    }

    private JsonNode? AnswerFor(string name, string method, object? parameters)
    {
        var there = Other(name);
        var file = there["config.get"]!["file"]!;
        switch (parameters)
        {
            case ConfigQuery { Generation: { } generation } q:
                if (Kept(name, generation) is not { } then) throw new RpcException(ErrorCode.NotFound, $"generation {generation}");
                SampleConfig.Replace(there, then.Text);
                there["config.get"]!["generation"] = generation;
                return Page(q with { Generation = null }, there["config.get"]);
            case ConfigQuery q: return Page(q, there["config.get"]);
            case PlanRequest { Target: PlanTarget.Takeover }: return TakeoverPlan(there);
            case PlanRequest q when method == Methods.ConfigPlan.Name && q.Target == PlanTarget.Write: return Plan();
            case ProfileQuery when method == Methods.ManagedStatus.Name: return SampleConfig.Status(file["config"]!);
            case ProfileQuery when method == Methods.SubscriptionList.Name:
                return new JsonArray([.. (file["config"]!["subscriptions"]?.AsArray() ?? []).Select(s => Listed(s!))]);
            case ProfileQuery when method == Methods.ManagedUpdate.Name: break;
            case ProfileQuery when method == Methods.ConfigHistory.Name: return new JsonArray([.. (_kept.GetValueOrDefault(name) ?? []).Select(v => Node(v.Entry with { Profile = name }))]);
            case Rollback back: SampleConfig.Replace(there, (Kept(name, back.Generation) ?? throw new RpcException(ErrorCode.NotFound, $"generation {back.Generation}")).Text); break;
            case SubscriptionUpdate { Name: var updated }: return Listed(file["config"]!["subscriptions"]!.AsArray().First(s => FieldText.Text(s!["name"]) == updated)!);
            case WritePatch { Patch: { } patch }: WriteOwn(there, Profile(name), patch); break;
            case WritePatch { Config: { } text }: ReplaceOwn(there, text); break;
            case Takeover taking: SampleConfig.TakeOver(there, taking.Patch); break;
            case HandBack: SampleConfig.HandBack(there, Provider(Profile(name))); break;
            default: throw new RpcException(ErrorCode.Unsupported, $"{method} is about the configuration in use");
        }
        var p = Profile(name).AsObject();
        Record(name, ProfileText(name).GetValue<string>(), file["text"]!.GetValue<string>(), parameters switch { Takeover => HistorySource.Takeover, HandBack => HistorySource.HandBack, Rollback => HistorySource.Rollback, _ => HistorySource.Write });
        p[TextKey] = file["text"]!.DeepClone();
        p["modified_at_ms"] = Clock.Now;
        Tell(p, file["config"]!);
        Push(new Notice.ProfileListChanged { Generation = Generation, Data = new Empty() });
        return new JsonObject { ["generation"] = Time(p, RevisionKey) + 1 };
    }

    /// <summary>Changes the user's own file. It follows its provider again once nothing in the routing is the user's any more.</summary>
    private static void WriteOwn(JsonObject answers, JsonNode profile, string patch)
    {
        bool was = SampleConfig.RoutesAsGiven(answers);
        SampleConfig.Write(answers, patch);
        if (!was && profile["provider"] is not null && SampleConfig.RoutesAsGiven(answers)) SampleConfig.HandBack(answers, Provider(profile));
    }

    private static void ReplaceOwn(JsonObject answers, string text)
    {
        if (answers["config.get"]!["file"]!["config"]!["managed"] is not null && SampleConfig.Read(text)["managed"] is null)
            throw new RpcException(ErrorCode.InvalidParams, "use config.takeover to write a managed configuration to the file", ReasonCode.RpcInvalidParams);
        SampleConfig.Replace(answers, text);
    }

    /// <summary>What the change of a provider's configuration into the user's own would do to its nodes: without a source of their own they stay as they are.</summary>
    private JsonNode TakeoverPlan(JsonObject answers)
    {
        var plan = Plan();
        var config = answers["config.get"]!["config"]!;
        plan["takeover"] = Node(new TakeoverNodes { FixedNodes = config["subscriptions"] is JsonArray { Count: > 0 } ? 0 : (ulong)(config["nodes"]?.AsArray().Count ?? 0) });
        return plan;
    }

    /// <summary>A page of a configuration, small enough that every reader has to put several together.</summary>
    private JsonNode Page(ConfigQuery q, JsonNode? other = null)
    {
        const int size = 8192;
        var view = other ?? _answers["config.get"]!;
        if (q.Generation is { } generation && generation != Generation)
        {
            // What was recorded names the earlier versions only: they lack the last rule.
            var config = (_versions.GetValueOrDefault(generation) ?? Effective).DeepClone();
            if (!_versions.ContainsKey(generation) && config["rules"] is JsonArray { Count: > 0 } rules) rules.RemoveAt(rules.Count - 1);
            view = new JsonObject { ["config"] = config, ["file"] = new JsonObject { ["config"] = config.DeepClone(), ["from_file"] = false }, ["generation"] = generation, ["overlays"] = new JsonArray() };
        }
        byte[] text = Encoding.UTF8.GetBytes(view.ToJsonString());
        int start = (int)Math.Min(q.Offset, (ulong)text.Length), end = Math.Min(start + size, text.Length);
        while (end < text.Length && (text[end] & 0xC0) == 0x80) end--;
        return Node(new ConfigPage
        {
            Generation = Time(view, "generation"), Revision = Convert.ToHexStringLower(SHA256.HashData(text)), Text = Encoding.UTF8.GetString(text[start..end]),
            Next = end < text.Length ? (ulong)end : null,
        })!;
    }

    /// <summary>The next generation, announced as the kernel does.</summary>
    private JsonObject Apply(HistorySource source, string actor = KernelStore.Actor)
    {
        if (source != HistorySource.ProfileSwitch && FileText != _filed) Record(Current, _filed, FileText, source);
        _filed = FileText;
        // After every version of the one in use.
        ulong next = Math.Max(Generation + 1, Time(Profile(Current), RevisionKey) + 1);
        _versions[Generation] = _applied;
        SampleEndpoints.Match(_answers, Effective);
        foreach (string holder in new[] { "daemon.info", "config.get", "device.get" }) _answers[holder]!["generation"] = next;
        if (_answers["config.history"] is JsonArray history && !JsonNode.DeepEquals(_applied, Effective))
        {
            var made = SampleConfig.Version(_applied, Effective, next, source, actor);
            if (_answers["config.get"]?["overlays"] is JsonArray { Count: > 0 } held)
                made["overlays"] = new JsonArray([.. held.Select(o => new JsonObject { ["id"] = o!["id"]!.DeepClone(), ["note"] = o["note"]?.DeepClone(), ["count"] = 1, ["ops"] = new JsonArray() })]);
            history.Add(made);
            _applied = Effective.DeepClone();
        }
        var change = new ConfigChange { Generation = next, Source = source, Actor = actor };
        if (_answers["insight.timeline"]?["entries"] is JsonArray timeline)
            timeline.Add(Node(new TimelineEntry { AtMs = Clock.Now, Actor = actor, Event = new Event.ConfigApplied { Data = change }, Level = ConclusionLevel.Passing }));
        Push(new Notice.ConfigApplied { Generation = next, Data = change });
        return Applied();
    }

    private void TellLinks() => Push(new Notice.LinkChanged { Generation = Generation, Data = _answers[Methods.LinkStatus.Name].Deserialize<LinkStatus>(Wire.Options)! });

    private async Task Read()
    {
        await Task.Delay(TimeSpan.FromSeconds(3));
        if (_answers[Methods.LinkStatus.Name]!["pairing"] is not null) EndPairing(LinkPairingState.Paired, new()
        {
            Id = "id-new", Name = "新手机", Platform = LinkPlatform.Android, Role = LinkRole.Guest, State = LinkState.Connected, Via = LinkPath.Lan, MayFollow = true, PairedAtMs = Clock.Now, LastSeenMs = Clock.Now,
        });
    }

    /// <summary>A paired device starts to look at this computer.</summary>
    public void StartLooking(string device)
    {
        lock (_lock)
        {
            var item = SampleLinks.Viewing(_answers[Methods.LinkStatus.Name].Deserialize<LinkStatus>(Wire.Options)!.Devices.First(d => d.Id == device));
            _answers[Methods.AttentionList.Name]!.AsArray().Add(Node<AttentionItem>(item));
            Push(new Notice.AttentionRaised { Generation = Generation, Data = item });
        }
    }

    private void StopLooking(string device)
    {
        var held = _answers[Methods.AttentionList.Name]!.AsArray();
        if (held.FirstOrDefault(a => FieldText.Text(a!["key"]) == "device_viewing:" + device).Deserialize<AttentionItem>(Wire.Options) is not AttentionItem.DeviceViewing item) return;
        held.RemoveAll(a => FieldText.Text(a!["key"]) == item.Key);
        Push(new Notice.AttentionResolved { Generation = Generation, Data = new AttentionResolution.DeviceViewing { Key = item.Key, Text = item.Text, SinceMs = item.SinceMs, Ended = AttentionEnd.NotInUse, EndedMs = Clock.Now, Data = item.Data } });
    }

    /// <summary>A device read the code, or the code ended without one.</summary>
    public void EndPairing(LinkPairingState state, LinkedDevice? by = null)
    {
        lock (_lock) SampleLinks.EndPairing(_answers, state, by);
        TellLinks();
    }

    // Agents

    private bool _refusesUndo;

    /// <summary>An agent changes a rule and the last resort, as `agent.changes` lists it then.</summary>
    /// <param name="refuses">Someone changes the file after it.</param>
    public void AgentChanged(bool refuses = false)
    {
        lock (_lock)
        {
            _refusesUndo = refuses;
            ulong from = Generation;
            SampleConfig.Write(_answers, """[{"op":"insert_rule","section":"rules","before":0,"value":{"domain":"wiki.example.net","to":"direct"}}]""");
            Apply(HistorySource.Write, "claude-code");
            _answers[Methods.AgentChanges.Name] = new JsonArray(Node(new AgentChange
            {
                Id = 1, Actor = "claude-code", SinceMs = Clock.Now, AtMs = Clock.Now, FromGeneration = from, Generation = Generation, File = true, Undoable = true,
                Sections = [new() { Section = Section.Rules, Changed = 1 }],
            }));
            TellAgents();
        }
    }

    private void TellAgents() => Push(new Notice.AgentChanges { Generation = Generation, Data = _answers[Methods.AgentChanges.Name].Deserialize<IReadOnlyList<AgentChange>>(Wire.Options)! });

    private JsonObject UndoAgent(ulong id)
    {
        if (_answers[Methods.AgentChanges.Name] is not JsonArray list || list.All(c => Time(c, "id") != id)) throw new RpcException(ErrorCode.NotFound, $"agent change {id} not found");
        if (_refusesUndo) throw new RpcException(ErrorCode.FileChanged, "file changed", ReasonCode.RpcFileChanged);
        SampleConfig.Write(_answers, """[{"op":"remove_rule","section":"rules","rule":0}]""");
        list.Clear();
        TellAgents();
        return Apply(HistorySource.Write);
    }

    // Flows

    private JsonArray FlowsIn(FlowScope scope) => _answers[scope switch
    {
        FlowScope.Closed => "flows.list.closed",
        FlowScope.Rejected => "flows.list.rejected",
        _ => "flows.list",
    }]!["flows"]!.AsArray();

    /// <summary>Keeps the record of a connection that ended or was refused, newest first. The kernel does so before it tells of it, and tells of none that did not come about.</summary>
    public void Keep(Flow flow) => FlowsIn(flow.State == FlowState.Rejected ? FlowScope.Rejected : FlowScope.Closed).Insert(0, JsonSerializer.SerializeToNode(flow, Wire.Options));

    private JsonObject Flows(FlowPage page)
    {
        if (page.Scope != FlowScope.Closed && (page.SinceMs ?? page.UntilMs) is not null) throw new RpcException(ErrorCode.InvalidParams, "since_ms and until_ms only apply to closed flows");
        var filter = page.Filter;
        var found = FlowsIn(page.Scope ?? FlowScope.Active).Select(f => (Node: f!, Flow: f!.Deserialize<Flow>(Wire.Options)!))
            .Where(f => (filter?.Outbound is not { } o || f.Flow.Route.Outbound == o || f.Flow.Route.Selectors.Any(s => s.Group == o))
                && (filter?.Id is not { } id || f.Flow.Id == id) && (page.SinceMs is not { } since || f.Flow.EndedMs >= since) && (page.UntilMs is not { } until || f.Flow.EndedMs < until)
                && (filter?.Session is not { } session || f.Flow.Detail?.Session is { } own && own.Id == session.Id && own.EstablishedMs == session.EstablishedMs)
                && (filter?.NetworkId is not { } network || f.Flow.NetworkId == network) && (filter?.Service is not { } service || f.Flow.Target?.Site?.Key == service)
                && (filter?.App is not { } app || f.Flow.App == app)).ToList();
        if (page.Sort == FlowSort.Rate) found = [.. found.OrderByDescending(f => f.Flow.DownloadRate + f.Flow.UploadRate)];
        var flows = new JsonArray([.. found.Skip((int)page.Offset).Take((int)page.Limit).Select(f => f.Node.DeepClone())]);
        // No message of the kernel's is larger.
        if (flows.Count > 100 && flows.ToJsonString().Length > 1 << 20) throw new RpcException(ErrorCode.MessageTooLarge, "Message too large");
        return new() { ["total"] = found.Count, ["flows"] = flows };
    }

    private JsonObject Close(CloseFlows close)
    {
        var active = FlowsIn(FlowScope.Active);
        var gone = close.Selection is CloseSelection.FlowId { FlowIdValue: var id } ? active.Where(f => Time(f, "id") == id).ToList() : [.. active];
        foreach (var f in gone)
        {
            active.Remove(f);
            f!["ended_ms"] = Clock.Now;
            f["state"] = FlowState.Closed.Name();
            f["end"] = new JsonObject { ["code"] = "flow.closed", ["reason"] = FlowEndReason.Closed.Name() };
            foreach (string side in new[] { "download_rate", "upload_rate" }) f[side] = 0UL;
            FlowsIn(FlowScope.Closed).Insert(0, f);
        }
        return new() { ["closed"] = gone.Count };
    }

    // State

    private JsonObject Select(Selection s)
    {
        var state = _answers["state.get"]!;
        SampleConfig.Pick(_answers, s.Group, s.Member);
        if (state["groups"]?[s.Group] is { } group) foreach (string side in new[] { "tcp", "udp" }) group[side] = s.Member;
        Push(new Notice.SelectorChanged { Generation = Generation, Data = s });
        return [];
    }

    private JsonObject SetMode(string mode)
    {
        string before = _answers["state.get"]!["mode"]!.GetValue<string>();
        _answers["state.get"]!["mode"] = mode;
        // What the insight shows belongs to the mode it was recorded in.
        Replace(mode is "direct" or "global" ? Load("home-" + mode) : Load("kernel"), n => n is "insight.outbounds" or "insight.services");
        Push(new Notice.ModeChanged { Generation = Generation, Data = new ModeChange { Mode = mode, Previous = before, Actor = KernelStore.Actor } });
        return [];
    }

    private JsonNode SetCapture(CaptureUpdate update)
    {
        var status = _answers["capture.get"]!;
        foreach (string side in new[] { "desired", "actual" })
        {
            if (update.SystemProxy is { } proxy) status[side]!["system_proxy"] = proxy;
            if (update.Tun is { } tun) status[side]!["tun"] = tun;
        }
        if (update.Inbound is { } inbound) status["desired"]!["inbound"] = inbound;
        Push(new Notice.CaptureChanged { Generation = Generation, Data = new CaptureChange { External = false, Status = status.Deserialize<CaptureStatus>(Wire.Options)! } });
        return status;
    }

    private JsonObject SetStandby(bool on)
    {
        var info = _answers["daemon.info"]!;
        if (on) info["active_since_ms"] = null;
        else if ((bool?)info["standby"] == true) info["active_since_ms"] = Clock.Now;
        info["standby"] = on;
        _answers["capture.get"]!["standby"] = on;
        return new() { ["standby"] = on };
    }

    private JsonNode Name(NetworkNaming naming)
    {
        var network = _answers["daemon.info"]!["network"]!;
        network["name"] = naming.Name ?? "";
        network["name_source"] = (naming.Name is null ? NetworkNameSource.Derived : NetworkNameSource.User).Name();
        return network;
    }

    /// <summary>How many of the next writes of device settings come after a change by someone else.</summary>
    public int Overtaken { get; set; }

    private JsonObject SetDevice(DeviceUpdate update)
    {
        if (Overtaken > 0)
        {
            Overtaken--;
            throw new RpcException(ErrorCode.GenerationConflict, "generation conflict");
        }
        var settings = _answers["device.get"]!["settings"]!.AsObject();
        foreach (var change in update.Changes.EnumerateObject())
        {
            var value = JsonNode.Parse(change.Value.GetRawText());
            // Endpoints are replaced one by one, anything else as a whole.
            if (change.Name == "endpoints" && settings["endpoints"] is JsonObject all) foreach (var (name, one) in value!.AsObject().ToList()) all[name] = one?.DeepClone();
            else settings[change.Name] = value;
        }
        if (settings["capture"] is { } capture && update.Changes.TryGetProperty("capture", out _)) SetCapture(capture.Deserialize<CaptureUpdate>(Wire.Options)!);
        return Apply(HistorySource.Device);
    }

    /// <summary>Every outbound a while after the other, near its last result; one that failed fails again.</summary>
    private async Task Test(LatencyTest test, CancellationToken cancel)
    {
        List<string> tags;
        lock (_lock)
        {
            var state = _answers["state.get"]!.Deserialize<RuntimeState>(Wire.Options)!;
            tags = [.. (test.Outbounds.Count > 0 ? test.Outbounds : state.Groups.Where(g => g.Value.Manual).Select(g => g.Key))
                .SelectMany(t => state.Groups.GetValueOrDefault(t)?.Members ?? [t]).Distinct()];
        }
        foreach (string tag in tags)
        {
            if (_live) await Task.Delay(Random.Shared.Next(60, 260), cancel);
            lock (_lock)
            {
                var results = _answers["state.get"]!["latency"]!;
                var last = results[tag]?.Deserialize<LatencyResult>(Wire.Options);
                ulong ms = last?.UnifiedMs is { } was && _live ? (ulong)(was * (0.92 + Random.Shared.NextDouble() * 0.16)) : last?.UnifiedMs ?? 118;
                var result = last is { Error: not null } ? last with { TestedAtMs = Clock.Now }
                    : new LatencyResult { Outbound = tag, TestedAtMs = Clock.Now, Url = last?.Url ?? "http://www.gstatic.com/generate_204", UnifiedMs = ms, ColdMs = ms * 3, Status = 204 };
                results[tag] = Node(result);
                Push(new Notice.LatencyTested { Generation = Generation, Data = result });
            }
        }
    }

    // Logs

    private JsonObject Logs(LogQuery q)
    {
        var log = _answers["logs.read"]!;
        var kept = log["entries"]!.AsArray().Where(e =>
            (q.Level is not { } level || WireEnum<LogLevel>.Parse(e!["level"]!.GetValue<string>()) <= level) && (q.BeforeSeq is not { } before || Time(e, "seq") < before));
        return new() { ["capacity"] = log["capacity"]!.DeepClone(), ["level"] = log["level"]!.DeepClone(), ["entries"] = new JsonArray([.. kept.TakeLast((int)q.Limit).Select(e => e!.DeepClone())]) };
    }

    /// <summary>Another process answers from now on: it has the last lines only and counts them from 1.</summary>
    public void Restart(int lines)
    {
        var info = _answers["daemon.info"]!;
        info["started_at_ms"] = Time(info, "started_at_ms") + 1;
        var log = _answers["logs.read"]!;
        var kept = log["entries"]!.AsArray().TakeLast(lines).Select(e => e!.DeepClone()).ToArray();
        for (int i = 0; i < kept.Length; i++) kept[i]["seq"] = i + 1;
        log["entries"] = new JsonArray(kept);
    }

    private JsonObject SetLogLevel(SetLogLevel request)
    {
        var log = _answers["logs.read"]!;
        string before = log["level"]!.GetValue<string>(), now = (request.Level ?? LogLevel.Info).Name();
        log["level"] = now;
        return new() { ["default"] = LogLevel.Info.Name(), ["level"] = now, ["previous"] = before };
    }

    // Configuration

    /// <summary>Where a created profile keeps its text; the reader of the list ignores it.</summary>
    private const string TextKey = "sample_text";
    /// <summary>Marks the one the first use made.</summary>
    private const string FirstKey = "sample_first";
    private JsonArray Profiles => _answers["profile.list"]!.AsArray();
    private JsonNode Profile(string name) => Profiles.FirstOrDefault(p => p!["name"]!.GetValue<string>() == name) ?? throw new RpcException(ErrorCode.NotFound, $"no profile {name}");

    private JsonObject SwitchProfile(string name)
    {
        var chosen = Profile(name);
        var config = _answers["config.get"]!;
        foreach (var p in Profiles)
        {
            if (p!["current"]!.GetValue<bool>()) p[TextKey] = config["file"]!["text"]!.DeepClone();
            p["current"] = p == chosen;
        }
        config["file"]!["profile"] = name;
        // Temporary changes belong to the configuration they were made on.
        _answers["overlay.list"] = new JsonArray();
        config["overlays"] = new JsonArray();
        _answers.Remove(SampleConfig.Theirs);
        if (chosen[TextKey] is { } kept && ConfigText.Parse(kept.GetValue<string>()) is { } made)
        {
            config["config"] = JsonNode.Parse(made.GetRawText());
            SampleConfig.Replace(_answers, kept.GetValue<string>());
        }
        Supplied();
        Push(new Notice.ProfileChanged { Generation = Generation, Data = new ProfileName { Name = name } });
        return Apply(HistorySource.ProfileSwitch);
    }

    /// <summary>The provider of the configuration in use, as the list and the status say it.</summary>
    private void Supplied()
    {
        var file = _answers["config.get"]!["file"]!["config"]!;
        var p = Profiles.First(p => p!["current"]!.GetValue<bool>())!.AsObject();
        if (SampleConfig.Status(file, 0) is { } status) _answers["managed.status"] = status;
        else _answers.Remove("managed.status");
        Tell(p, file);
    }

    /// <summary>The list says who supplies a file, or who did before it became the user's own.</summary>
    private static void Tell(JsonObject p, JsonNode file)
    {
        if (file["managed"]?["url"] is { } url)
        {
            (p["source"], p["updated_at_ms"]) = (url.DeepClone(), Clock.Now);
            p.Remove("provider");
            return;
        }
        if (p["source"] is { } was) p["provider"] = was.DeepClone();
        p.Remove("source");
        p.Remove("updated_at_ms");
    }

    private static string Provider(JsonNode profile) => profile["provider"]?.GetValue<string>() ?? throw new RpcException(ErrorCode.InvalidParams, "no provider");

    /// <summary>One node for each line that looks like a share link.</summary>
    private static JsonObject ParseNodes(string text) => new()
    {
        ["nodes"] = new JsonArray([.. text.Split('\n').Where(l => l.Contains("://")).Select((l, i) => new JsonObject
        {
            ["name"] = Uri.UnescapeDataString(l.Split('#', 2) is [_, var name] ? name.Trim() : $"node {i + 1}"), ["type"] = l.Split("://")[0].Trim(), ["server"] = "server.example.com:443",
        })]),
        ["skipped"] = new JsonArray(),
    };

    private JsonObject CreateProfile(NewProfile profile)
    {
        if (profile.Config is { } given) SampleConfig.Read(given);
        bool first = profile.FirstUse == true;
        if (profile is { Url: { } address, FirstUse: not true } && Profiles.FirstOrDefault(p => FieldText.Text(p!["source"]) == address) is { } known)
        {
            string there = FieldText.Text(known["name"]);
            if (profile.Select == true) SwitchProfile(there);
            return new() { ["name"] = there, ["existing"] = true };
        }
        // The one the first use made before leaves its name to the new one, and goes once that is there.
        var earlier = first ? Profiles.Where(p => p![FirstKey] is not null).ToList() : [];
        foreach (var p in earlier) p!["name"] = "";
        // What its provider calls it.
        string name = profile.Name ?? ImportPlan.Unique("示例机场", Profiles.Select(p => p!["name"]!.GetValue<string>()).ToHashSet());
        if (first) name = ImportPlan.Unique(name, Profiles.Select(p => p!["name"]!.GetValue<string>()).ToHashSet());
        else if (Profiles.Any(p => p!["name"]!.GetValue<string>() == name)) throw new RpcException(ErrorCode.InvalidParams, $"profile {name} exists");
        var made = new JsonObject
        {
            ["name"] = name, ["current"] = false, ["modified_at_ms"] = Clock.Now,
            [TextKey] = profile.Url is { } url ? SampleConfig.Address(url) : profile.Config ?? Copied(profile.From ?? _answers["config.get"]!["file"]!["profile"]!.GetValue<string>()),
        };
        if (profile.Url is not null) (made["source"], made["updated_at_ms"]) = (profile.Url, Clock.Now);
        Profiles.Add(made);
        Push(new Notice.ProfileListChanged { Generation = Generation, Data = new Empty() });
        if (profile.Select) SwitchProfile(name);
        // The kernel's own file, which only holds the place, is no configuration to choose.
        foreach (var gone in Profiles.Where(p => earlier.Contains(p) || p != made && p![TextKey]?.GetValue<string>() == ServiceModel.EmptyConfig && FieldText.Text(p["name"]) == ImportPlan.First).ToList()) Profiles.Remove(gone);
        if (first) made[FirstKey] = true;
        return new() { ["name"] = name };
    }

    private JsonObject RenameProfile(RenameProfile rename)
    {
        var renamed = Profile(rename.Name);
        renamed["name"] = rename.NewName;
        if (_kept.Remove(rename.Name, out var versions)) _kept[rename.NewName] = versions;
        if (renamed["current"]!.GetValue<bool>()) _answers["config.get"]!["file"]!["profile"] = rename.NewName;
        Push(new Notice.ProfileListChanged { Generation = Generation, Data = new Empty() });
        return [];
    }

    private JsonObject DeleteProfile(string name)
    {
        Profiles.Remove(Profile(name));
        _kept.Remove(name);
        Push(new Notice.ProfileListChanged { Generation = Generation, Data = new Empty() });
        return [];
    }

    private JsonNode ProfileText(string name) =>
        Profile(name) is var p && !p["current"]!.GetValue<bool>() && p[TextKey] is { } own ? own.DeepClone() : _answers["config.get"]!["file"]!["text"]!.DeepClone();

    /// <summary>A copy of one that follows another device has everything now, and follows nothing.</summary>
    private string Copied(string from) => Profile(from)["current"]!.GetValue<bool>() && SampleLinks.Whole(_answers) is { } whole ? ImportPlan.Standalone(whole.Deserialize<JsonElement>()) : ProfileText(from).GetValue<string>();

    private JsonObject AddOverlay(NewOverlay request)
    {
        ulong id = _answers["overlay.list"]!.AsArray().Select(o => Time(o, "id")).DefaultIfEmpty().Max() + 1;
        foreach (ulong replaced in request.ReplacesOverlays ?? []) EndOverlay(replaced);
        var overlay = new JsonObject
        {
            ["id"] = id, ["actor"] = request.Actor, ["note"] = request.Note, ["created_at_ms"] = Clock.Now, ["ops"] = JsonNode.Parse(request.Patch), ["requires"] = new JsonArray(),
        };
        if (request.ExpiresInMs is { } expires) overlay["expires_at_ms"] = Clock.Now + expires;
        _answers["overlay.list"]!.AsArray().Add(overlay);
        SampleConfig.Patch(Effective, overlay["ops"]!);
        SampleConfig.Carry(_answers, overlay["ops"]!);
        SampleConfig.Follow(_answers);
        _answers["config.get"]!["overlays"] = _answers["overlay.list"]!.DeepClone();
        Apply(HistorySource.OverlayAdded);
        if (_answers["insight.timeline"]?["entries"] is JsonArray timeline)
            timeline.Add(Node(new TimelineEntry { AtMs = Clock.Now, Actor = request.Actor, Event = new Event.OverlayAdded { Data = overlay.Deserialize<Overlay>(Wire.Options)! }, Level = ConclusionLevel.Passing }));
        return new() { ["generation"] = Generation, ["id"] = id };
    }

    private JsonNode Effective => _answers["config.get"]!["config"]!;

    /// <summary>What one test of a site took.</summary>
    private static InsightSiteOutbound Probed(string outbound, params (InsightLeg Leg, double Ms)[] parts) => new()
    {
        Outbound = outbound, Condition = InsightCondition.Fine, DownloadedBytes = 0, Failed = 0, Flows = 0, UploadedBytes = 0,
        Response = new() { Enough = true, NowMs = parts.Sum(p => p.Ms), Samples = 1 },
        Segments = [.. parts.Select(p => new InsightSegment { Leg = p.Leg, Enough = true, NowMs = p.Ms, Samples = 1 })],
    };

    /// <summary>What a change would do: nothing worth telling.</summary>
    private JsonNode Plan()
    {
        var plan = _answers["config.plan"]?.DeepClone() ?? Node(new Preview
        {
            AffectedFlows = 4, BaseGeneration = Generation,
            Diff = new() { Affected = [], Components = [], DnsRulesChanged = false, DnsSettingsChanged = false, RouteRulesChanged = false, RouteSettingsChanged = false },
        })!;
        plan["base_generation"] = Generation;
        // They were recorded of the rules as they stood then.
        List<string> names = [.. (Effective["rules"]?.AsArray() ?? []).Select(r => FieldText.Text(r!["name"]))];
        foreach (var finding in plan["findings"]?.AsArray().ToList() ?? [])
            foreach (var (place, name) in new[] { ("rule", "name"), ("shadowed_by", "shadowed_by_name") })
                if (names.IndexOf(FieldText.Text(finding![name])) is >= 0 and var at) finding[place] = at;
                else plan["findings"]!.AsArray().Remove(finding);
        return plan;
    }

    private JsonNode UpdateSets(IReadOnlyList<string>? names)
    {
        var sets = _answers["rule_set.list"]!;
        foreach (var set in sets.AsArray())
            if (names?.Contains(set!["name"]!.GetValue<string>()) != false && set!["type"]!.GetValue<string>() == "remote") set["checked_at_ms"] = Clock.Now;
        return sets;
    }

    private JsonNode? EndOverlay(ulong id)
    {
        var list = _answers["overlay.list"]!.AsArray();
        if (list.FirstOrDefault(o => Time(o, "id") == id) is not { } gone) return null;
        list.Remove(gone);
        SampleConfig.Carry(_answers, gone["ops"]!, back: true);
        SampleConfig.Settle(_answers);
        _answers["config.get"]!["overlays"] = list.DeepClone();
        return gone;
    }

    private JsonObject RemoveOverlay(ulong id)
    {
        var gone = EndOverlay(id) ?? throw new RpcException(ErrorCode.NotFound, $"no overlay {id}");
        var applied = Apply(HistorySource.OverlayRemoved);
        Push(new Notice.OverlayRemoved { Generation = Generation, Data = gone.Deserialize<Overlay>(Wire.Options)! });
        return applied;
    }

    // Time passing

    /// <summary>The recorded seconds.</summary>
    internal IReadOnlyList<JsonNode> Minute => [.. _answers["traffic.history.second"]!["points"]!.AsArray().Select(p => p!.DeepClone())];

    private async Task Tick(CancellationToken cancel)
    {
        using var timer = new PeriodicTimer(TimeSpan.FromSeconds(1));
        var recorded = Minute;
        for (int i = 0; ; i++)
        {
            try
            {
                if (!await timer.WaitForNextTickAsync(cancel)) return;
            }
            catch (OperationCanceledException)
            {
                return;
            }
            lock (_lock) Second(i, recorded);
        }
    }

    /// <summary>What a second brings, of a minute that comes again and again from when it was recorded.</summary>
    internal void Second(int second, IReadOnlyList<JsonNode> minute)
    {
        var point = minute[second % minute.Count].DeepClone();
        point["time_ms"] = RecordedAtMs + (ulong)second * 1000;
        var points = _answers["traffic.history.second"]!["points"]!.AsArray();
        points.Add(point.DeepClone());
        if (points.Count > 60) points.RemoveAt(0);
        if (_kinds.Contains(EventKind.TrafficTotal)) Push(new Notice.TrafficTotal { Generation = Generation, Data = point.Deserialize<TrafficPoint>(Wire.Options)! });
        if (_kinds.Contains(EventKind.Traffic)) Push(new Notice.Traffic { Generation = Generation, Data = Move(point, (ulong)second) });
        if (_said.Count > 0) Bustle(second);
        else if (_kinds.Contains(EventKind.Log) && second % 7 == 6) Say(Clock.Now);
    }

    /// <summary>What the running flows move in a second.</summary>
    private TrafficSample Move(JsonNode point, ulong second)
    {
        var moved = new List<FlowTraffic>();
        foreach (var f in FlowsIn(FlowScope.Active))
        {
            var (down, up) = SampleDay.Speed(Time(f, "id"), second);
            if (down == 0 && Time(f, "download_rate") == 0) continue;
            (f!["download_rate"], f["upload_rate"], f["downloaded_bytes"], f["uploaded_bytes"]) = (down, up, Time(f, "downloaded_bytes") + down, Time(f, "uploaded_bytes") + up);
            if (down > 0) moved.Add(new() { Id = Time(f, "id"), DownloadRate = down, UploadRate = up, DownloadedBytes = Time(f, "downloaded_bytes"), UploadedBytes = Time(f, "uploaded_bytes") });
        }
        return new() { Point = point.Deserialize<TrafficPoint>(Wire.Options)!, Flows = moved };
    }

    /// <summary>A second in which a lot happens: lines are written, connections open and others end.</summary>
    private void Bustle(int second)
    {
        for (int i = 0; i < 4; i++) Say(Clock.Now);
        if (!_kinds.Contains(EventKind.FlowOpened)) return;
        var active = FlowsIn(FlowScope.Active);
        const ulong first = 1_000_000;
        for (ulong i = 0; i < 2; i++)
        {
            var flow = active[(second * 2 + (int)i) % active.Count]!.DeepClone();
            (flow["id"], flow["started_ms"], flow["downloaded_bytes"], flow["uploaded_bytes"]) = (first + (ulong)second * 2 + i, Clock.Now, 0UL, 0UL);
            active.Add(flow);
            Push(new Notice.FlowOpened { Generation = Generation, Data = flow.Deserialize<Flow>(Wire.Options)! });
        }
        if (active.Where(f => Time(f, "id") >= first).ToList() is not { Count: > 24 } mine) return;
        foreach (ulong id in mine.Take(2).Select(f => Time(f, "id")).ToList())
        {
            Close(new() { Selection = new CloseSelection.FlowId { FlowIdValue = id } });
            var ended = FlowsIn(FlowScope.Closed)[0].Deserialize<Flow>(Wire.Options)!;
            Push(new Notice.FlowClosed { Generation = Generation, Data = new() { Id = id, DownloadedBytes = ended.DownloadedBytes, UploadedBytes = ended.UploadedBytes, Route = ended.Route, Reason = FlowEndReason.Closed } });
        }
    }

    private void Say(ulong at)
    {
        var entries = _answers["logs.read"]!["entries"]!.AsArray();
        ulong seq = ++_logSeq;
        var entry = _said.Count > 0 ? _said[(int)(seq % (ulong)_said.Count)].DeepClone()
            : new JsonObject { ["level"] = LogLevel.Debug.Name(), ["message"] = $"dns answer www.example.com from cache ({seq % 90} s left)" };
        (entry["seq"], entry["time_ms"]) = (seq, at);
        entries.Add(entry);
        if (entries.Count > LogsModel.Most) entries.RemoveAt(0);
        if (_kinds.Contains(EventKind.Log)) Push(new Notice.Log { Generation = Generation, Data = entry.Deserialize<LogEntry>(Wire.Options)! });
    }
}
