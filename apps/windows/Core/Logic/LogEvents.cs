using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

public enum LogKind { Config, Node, RuleSet, Tailscale, Dns, System, Other }

/// <summary>An object a line names, which a page can open.</summary>
public abstract record LogLink(string Name)
{
    /// <summary>A node or a group.</summary>
    public sealed record Outbound(string Name) : LogLink(Name);
    public sealed record Service(string Name) : LogLink(Name);
    public sealed record RuleSet(string Name) : LogLink(Name);
    /// <summary>A network by its identifier.</summary>
    public sealed record Network(string Name) : LogLink(Name);
    /// <summary>A Tailscale device.</summary>
    public sealed record Peer(string Name) : LogLink(Name);
}

/// <summary>A piece of a sentence: words, or an object's name.</summary>
public readonly record struct LogPart(string Text, LogLink? Link = null);

/// <summary>
/// A kernel event as the log page shows it: its kind, the text table's sentence for it with the
/// objects it names, and its details. A line without an event stays as the kernel wrote it.
/// </summary>
public sealed record LogEvent(LogKind Kind, IReadOnlyList<LogPart> Parts, IReadOnlyList<(string Label, string Value)> Fields, bool Raw = false)
{
    public string Text { get; } = string.Concat(Parts.Select(p => p.Text));

    /// <summary>What it tells of, when that is not what its kind is named for first.</summary>
    public ConclusionObjectKind? About { get; init; }

    public static LogEvent Of(LogEntry entry) => (entry.Event is { } e ? LogWords.Render(e) : null) ?? new(LogKind.Other, [new(entry.Message)], [], true);

    /// <summary>The line with each network it names called what the kernel calls it now.</summary>
    public LogEvent Named(Func<string, string?> network) => !Parts.Any(p => p.Link is LogLink.Network) ? this
        : new(Kind, [.. Parts.Select(p => p.Link is LogLink.Network n && network(n.Name) is { } name ? p with { Text = name } : p)], Fields, Raw) { About = About };

    public static string Title(LogKind kind) => kind switch
    {
        LogKind.Config => L.Get("Configuration"), LogKind.Node => "节点和选择组", LogKind.RuleSet => Words.RuleSet, LogKind.Tailscale => "Tailscale", LogKind.Dns => "DNS",
        LogKind.System => "系统和服务", _ => L.Get("Other"),
    };
}

/// <summary>The sentences for the kernel's events.</summary>
public static class LogWords
{
    private const string Separator = " · ";

    /// <summary>The values of a phrase's placeholders.</summary>
    private sealed class Values : Dictionary<string, IReadOnlyList<LogPart>>
    {
        public Values Put(string name, string? value) => Put(name, new LogPart(value ?? ""));
        public Values Put(string name, params IReadOnlyList<LogPart> value)
        {
            if (value.Any(p => p.Text.Length > 0)) this[name] = value;
            return this;
        }
    }

    private static Values With(string name, string? value) => new Values().Put(name, value);
    private static Values With(string name, params IReadOnlyList<LogPart> value) => new Values().Put(name, value);

    private static LogPart Out(string name) => new(Nodes.Label(name), new LogLink.Outbound(name));
    private static LogPart Group(string name) => new(Nodes.GroupLabel(name), new LogLink.Outbound(name));
    private static LogPart Set(string name) => new(name, new LogLink.RuleSet(name));
    private static LogPart Peer(string name) => new(name, new LogLink.Peer(name));
    private static LogPart Net(string id, string? name = null) => new(name ?? id, new LogLink.Network(id));
    private static LogPart Site(string name, string? called) => new(called ?? Words.Site(name), new LogLink.Service(name));

    /// <summary>The phrase filled as `TextTable.Fill` fills text: a ` · ` part with a placeholder that has no value is left out.</summary>
    private static List<LogPart> Fill(string phrase, Values values)
    {
        var o = new List<LogPart>();
        void Add(LogPart p)
        {
            if (p.Text.Length == 0) return;
            if (p.Link is null && o.Count > 0 && o[^1].Link is null) o[^1] = new(o[^1].Text + p.Text);
            else o.Add(p);
        }
        bool first = true;
        foreach (string segment in phrase.Split(Separator))
        {
            var parts = new List<LogPart>();
            int at = 0;
            bool complete = true;
            while (complete && segment.IndexOf('{', at) is >= 0 and var open && segment.IndexOf('}', open) is >= 0 and var close)
            {
                complete = values.TryGetValue(segment[(open + 1)..close], out var value);
                parts.Add(new(segment[at..open]));
                parts.AddRange(value ?? []);
                at = TextTable.After(value is { Count: > 0 } ? value[^1].Text : null, segment, close + 1);
            }
            if (!complete) continue;
            if (!first) Add(new(Separator));
            first = false;
            parts.ForEach(Add);
            Add(new(segment[at..]));
        }
        return o;
    }

    private static List<LogPart> Say(string key, Values? values = null) => Fill(TextTable.Event.GetValueOrDefault(key, key), values ?? []);

    /// <summary>The details that have a value.</summary>
    private static (string, string)[] Facts(params (string Label, string? Value)[] facts) =>
        [.. facts.Where(f => !string.IsNullOrEmpty(f.Value)).Select(f => (f.Label, f.Value!))];

    private static LogEvent Line(LogKind kind, string key, Values? values = null, (string, string)[]? facts = null) => new(kind, Say(key, values), facts ?? []);

    private static List<LogPart> After(List<LogPart> parts, string? more) => string.IsNullOrEmpty(more) ? parts : [.. parts, new(Separator + more)];

    /// <summary>Who did it. The apps name themselves `… App`, the command line `rivulet …`; someone logged in over HTTP used the panel.</summary>
    public static string? Who(string? actor, string? account = null) => !string.IsNullOrEmpty(account) ? "面板" : actor switch
    {
        // The source says it already: the subscription brought it.
        null or "" or "managed provider" => null,
        "startup" => L.Get("Start"),
        "expiry" => "到期",
        "SIGHUP" => L.Get("CommandLine"),
        _ when actor == "App" || actor.EndsWith(" App", StringComparison.Ordinal) => "App",
        _ when actor.StartsWith("rivulet ", StringComparison.Ordinal) => L.Get("CommandLine"),
        _ when actor.StartsWith("rollback to ", StringComparison.Ordinal) => "回滚",
        _ => AgentText.Known(actor) ?? actor,
    };

    /// <summary>What made a generation of the configuration.</summary>
    public static string? Origin(HistorySource? source, string? actor, string? account) => source switch
    {
        HistorySource.Startup or HistorySource.StartupChanged => L.Get("Start"),
        HistorySource.ManagedUpdate => Words.Subscription,
        HistorySource.Conversion => "导入",
        HistorySource.FollowUpdate => "跟随更新",
        HistorySource.Device => "本机设置",
        HistorySource.Write => Who(actor, account) ?? "写入文件",
        HistorySource.ProfileSwitch => "切换配置",
        HistorySource.Rollback => "回滚",
        HistorySource.Takeover or HistorySource.HandBack => ConfigText.Source(source),
        HistorySource.OverlayAdded or HistorySource.OverlayRemoved or HistorySource.OverlayExpired => Words.Word("state_store.overlays"),
        _ => Who(actor, account),
    };

    /// <summary>A space between when the first ends in a Latin letter or a digit.</summary>
    private static string Glue(string a, string b) => a.Length > 0 && (char.IsAsciiLetterOrDigit(a[^1]) || a[^1] == '_') ? $"{a} {b}" : a + b;

    /// <summary>A flow error's category, as the kernel writes it (`io (connection reset)`), in the words of the reason it stands for.</summary>
    private static string Failure(string category)
    {
        string code = category.Split(' ')[0] switch { "refused" => "connect_refused", "dns" => "dns_failed", var c => c };
        return TextTable.Reason.GetValueOrDefault("outbound." + code) ?? category;
    }

    public static LogEvent? Render(Event e) => e switch
    {
        Event.FakeipChanged { Data: var d } => Line(LogKind.Dns, "fakeip_changed", With("reason", ReasonText.Of(d))),
        Event.FlowOpened { Data: var d } => Line(LogKind.Node, "flow_opened", With("destination", d.Destination).Put("outbound", Out(d.Route.Outbound)),
            Facts(("来源", d.Source), ("入站", d.Inbound), (L.Get("Connect"), $"#{d.Id}"))),
        Event.FlowClosed { Data: var d } => Line(LogKind.Node, "flow_closed", With("id", $"{d.Id}").Put("outbound", Out(d.Route.Outbound)),
            Facts((Words.Upload, Format.Bytes(d.UploadedBytes)), (Words.Download, Format.Bytes(d.DownloadedBytes)), ("错误", d.Error is null ? null : ReasonText.Of(d.Code, d.Params, d.Error)))),
        Event.FlowRejected { Data: var d } => Line(LogKind.Node, "flow_rejected", With("destination", d.Destination),
            Facts(("来源", d.Source), ("入站", d.Inbound), (L.Get("Reason"), ReasonText.Of(d.Code, d.Params, d.Reason)))),
        Event.ConfigApplied { Data: var d } => new(LogKind.Config, After(Say("config_applied"), Origin(d.Source, d.Actor, d.Account)),
            Facts(("发起", Who(d.Actor, d.Account)), (L.Get("Accounts"), d.Account))),
        Event.ProfileChanged { Data: var d } => Line(LogKind.Config, "profile_changed", With("name", d.Name)),
        Event.ProfileListChanged => Line(LogKind.Config, "profile_list_changed"),
        Event.AgentChanges => Line(LogKind.Config, "agent_changes"),
        Event.ComponentError { Data: var d } => Line(LogKind.Node, "component_error", With("name", Out(d.Name)).Put("error", Failure(d.Category)),
            Facts(("目标", d.Target), (L.Get("Reason"), ReasonText.Of(d.Code, d.Params, Failure(d.Category))))),
        Event.ComponentRebuilt { Data: var d } => Rebuilt(d),
        Event.SelectorChanged { Data: var d } => new(LogKind.Node,
            After(Say("selector_changed", With("group", Group(d.Group)).Put("member", Out(d.Member))), d.Replaced is { } gone ? $"{gone} 已不在" : null), []) { About = ConclusionObjectKind.Group },
        Event.GroupSwitched { Data: { Network: Network.Udp, Member: null, Code: not null } d } =>
            new(LogKind.Node, [new(ReasonText.Of(d.Code, d.Params, d.Group))], []) { About = ConclusionObjectKind.Group },
        Event.GroupSwitched { Data: var d } => new(LogKind.Node, After(Say(d.Previous is null ? "group_switched" : "group_switched/from",
            With("group", Group(d.Group)).Put("previous", d.Previous is { } was ? Out(was) : default(LogPart) with { Text = "" }).Put("member", d.Member is { } now ? Out(now) : new("—"))
                .Put("reason", Words.Word("group_switch_reason", d.Reason.Name()))), d.Network == Network.Udp ? "UDP" : null), []) { About = ConclusionObjectKind.Group },
        Event.LatencyTested { Data: { Error: { } failed } d } => Line(LogKind.Node, "latency_tested/failed", With("outbound", Out(d.Outbound)),
            Facts((L.Get("Reason"), ReasonText.Of(failed.Code, failed.Params, failed.Message)), ("网址", d.Url))),
        Event.LatencyTested { Data: var d } => Line(LogKind.Node, "latency_tested",
            With("outbound", Out(d.Outbound)).Put("latency", (d.UnifiedMs ?? d.ColdMs) is { } ms ? $"{ms} ms" : "—"),
            Facts(("新连接", d.ColdMs is { } cold ? $"{cold} ms" : null), ("网址", d.Url))),
        Event.RuleSetUpdated { Data: var d } => Line(LogKind.RuleSet, "rule_set_updated", With("tag", Set(d))),
        Event.RuleSetFailed { Data: var d } => Line(LogKind.RuleSet,
            d.Fallback switch { RuleSetFallback.Empty => "rule_set_failed/empty", RuleSetFallback.Previous => "rule_set_failed/previous", _ => "rule_set_failed" },
            With("tag", Set(d.Name)), Facts((L.Get("Reason"), ReasonText.Of(d.Code, d.Params, d.Error)))),
        Event.SubscriptionUpdated { Data: var d } => Line(LogKind.Node, "subscription_updated",
            With("name", d.Name).Put("added", Some(d.Added)).Put("removed", Some(d.Removed)).Put("renamed", Some(d.Renamed))) with { About = ConclusionObjectKind.Subscription },
        Event.SubscriptionFailed { Data: var d } => Line(LogKind.Node, "subscription_failed", With("name", d.Name), Facts((L.Get("Reason"), ReasonText.Of(d.Code, d.Params, d.Error)))) with { About = ConclusionObjectKind.Subscription },
        Event.ManagedFailed { Data: var d } => Line(LogKind.Config, "managed_failed", null, Facts((L.Get("Reason"), ReasonText.Of(d.Code, d.Params, d.Error)))),
        Event.ManagedPending { Data: var d } => Line(LogKind.Config, "managed_pending", null, Facts((L.Get("Reason"), ReasonText.Of(d.Code, d.Params, d.Reason)))),
        Event.LinkChanged => Line(LogKind.Config, "link_changed"),
        Event.LinkViewed { Data: var d } => Line(LogKind.Config, "link_viewed", With("device", d.Name).Put("viewer", d.Viewer)),
        Event.FollowChanged { Data: var d } => Line(LogKind.Config, d.Problem is null ? "follow_changed" : "follow_changed/problem",
            With("device", d.Source.DeviceName).Put("profile", d.Source.Profile).Put("reason", d.Problem is { } p ? ReasonText.Of(p.Code, p.Params, p.Error) : null)),
        Event.ModeChanged { Data: var d } => new(LogKind.Config,
            After(Say("mode_changed", With("previous", Words.Mode(d.Previous)).Put("mode", Words.Mode(d.Mode))), Who(d.Actor, d.Account)), Facts((L.Get("Accounts"), d.Account))),
        Event.CaptureChanged { Data.Status: var s } => Captured(s),
        Event.OverlayAdded { Data: var d } => Modified("overlay_added", d),
        Event.OverlayRemoved { Data: var d } => Modified("overlay_removed", d),
        Event.OverlayExpired { Data: var d } => Modified("overlay_expired", d),
        Event.OverlayInvalidated { Data: var d } => new(LogKind.Config, Temporary("overlay_invalidated", d.Overlay), Facts((L.Get("Reason"), ReasonText.Of(d.Code, d.Params, d.Reason)))),
        Event.StateProblem { Data: var d } => State(d),
        Event.ConfigProblem { Data: var d } => Config(d),
        Event.ResourceProblem { Data: var d } => Resource(d),
        Event.RoutingProblem { Data: var d } => Routing(d),
        Event.SystemProblem { Data: var d } => System(d),
        Event.ControlProblem { Data: var d } => Control(d),
        Event.RoutesChanged { Data: var d } => Routes(d),
        Event.SocketFailed { Data: var d } => new(LogKind.System, [new(ReasonText.Phrase(d.Code.Name(), d.Params) ?? Words.Text(TextTable.Event, "socket_failed"))], []),
        Event.SystemResumed { Data: var d } => Line(LogKind.System, "system_resumed", With("slept", Format.Duration(d.SleptMs)),
            Facts(("此前短睡", d.ShortSleeps > 0 ? L.Count("Times", d.ShortSleeps) : null))),
        Event.NetworkChanged { Data.Network: { } n } => Line(LogKind.System, "network_changed", With("network", Net(n.Id, NetworkNames.Label(n)))),
        Event.NetworkChanged => Line(LogKind.System, "network_changed/offline"),
        Event.ObservationAdded { Data: var d } => Observation(d, "observation_added"),
        Event.ObservationCleared { Data: var d } => Observation(d, "observation_cleared"),
        Event.MemoryReclaimed { Data: var d } => Line(LogKind.System, "memory_reclaimed", With("freed", Format.Bytes(d.FreedBytes))),
        Event.InsightFindingStarted { Data: var d } => Finding(d, false),
        Event.InsightFindingEnded { Data: var d } => Finding(d, true),
        Event.AttentionRaised { Data: var d } => Attention("attention_raised", d),
        Event.AttentionUpdated { Data: var d } => Attention("attention_updated", d),
        Event.AttentionResolved { Data: var d } => Attention("attention_resolved", d, Words.Text(TextTable.ConclusionEnd, d.Ended.Name())),
        Event.ConclusionStarted { Data: var d } => Conclude("conclusion_started", d.Kind, d.Text, d.Object.Kind, d.Args),
        Event.ConclusionUpdated { Data: var d } => Conclude("conclusion_updated", d.Kind, d.Text, d.Object.Kind, d.Args),
        Event.ConclusionEnded { Data: var d } => Conclude("conclusion_ended", d.Kind, d.Text, d.Object.Kind, d.Args, d.Ended),
        Event.Lifecycle { Data: var d } => Step(d),
        Event.TailscaleStatus { Data: var d } => Line(LogKind.Tailscale, "tailscale_status",
            With("name", d.Name).Put("state", Words.Word("tailscale_state", d.State.Name())).Put("peers", $"{d.Peers.Count}"),
            Facts(("错误", d.Error is null ? null : ReasonText.Of(d.Code, d.Params, d.Error)))),
        Event.TaildropReceived { Data: var d } => Line(LogKind.Tailscale, "taildrop_received", With("from", Peer(d.From)).Put("filename", d.Filename), Facts(("大小", Format.Bytes(d.Size)))),
        Event.TaildropSending { Data: var d } => Line(LogKind.Tailscale,
            d.State is TaildropSendState.Done or TaildropSendState.Failed or TaildropSendState.Canceled ? "taildrop_sending/" + d.State.Name() : "taildrop_sending",
            With("target", Peer(d.Target)).Put("filename", d.Filename), Facts(("大小", Format.Bytes(d.Size)), (L.Get("Reason"), d.Error is null ? null : ReasonText.Of(d.Code, d.Params, d.Error)))),
        // These never come as a line.
        _ => null,
    };

    private static string? Some(ulong n) => n > 0 ? $"{n}" : null;

    private static LogEvent Rebuilt(Rebuild r)
    {
        var (kind, name) = r.Kind switch
        {
            "outbound" => (LogKind.Node, Out(r.Name)),
            "rule_set" => (LogKind.RuleSet, Set(r.Name)),
            _ when r.Kind.StartsWith("dns", StringComparison.Ordinal) => (LogKind.Dns, new(r.Name)),
            _ => (LogKind.System, new LogPart(r.Name)),
        };
        return Line(kind, "component_rebuilt", With("name", name), Facts((L.Get("Reason"), ReasonText.Of(r.Code, r.Params, r.Reason))));
    }

    private static LogEvent Captured(CaptureStatus s)
    {
        string? have = CaptureLook.Label(s.Actual);
        // Standing by, nothing is wanted.
        string want = s.Standby && have is not null ? have : CaptureLook.Label(s.Desired.SystemProxy, s.Desired.Tun);
        return Line(LogKind.System, have is null || have == want ? "capture_changed" : "capture_changed/differs", With("desired", want).Put("actual", have),
            Facts((L.Get("Reason"), s.Reason is null ? null : ReasonText.Of(s.Code, s.Params, s.Reason))));
    }

    private static LogEvent Modified(string key, Overlay o) =>
        new(LogKind.Config, key == "overlay_expired" ? Temporary(key, o) : After(Temporary(key, o), Who(o.Actor, o.Account)), Facts((L.Get("Accounts"), o.Account)));

    /// <summary>What became of a temporary change, by what it is for.</summary>
    private static List<LogPart> Temporary(string key, Overlay o)
    {
        if (o.Note is not { Length: > 0 } note) return Say(key + "/unnamed", With("id", $"{o.Id}"));
        if (key != "overlay_added") return Say(key, With("note", note));
        return o.ExpiresAtMs is { } end && end > o.CreatedAtMs ? Say(key, With("note", note).Put("duration", Format.Duration(end - o.CreatedAtMs))) : Say(key + "/lasting", With("note", note));
    }

    /// <summary>A conclusion's headline with the objects it names.</summary>
    private static List<LogPart> Headline(string kind, string text, IReadOnlyDictionary<string, string>? args)
    {
        var values = new Values();
        foreach (var (name, value) in ConclusionText.Args(args)) values.Put(name, value);
        void Link(string name, Func<string, LogPart> part)
        {
            if (args?.GetValueOrDefault(name) is { Length: > 0 } value) values.Put(name, part(value));
        }
        Link("outbound", Out);
        Link("group", Group);
        Link("network", id => Net(id));
        Link("service", name => Site(name, args?.GetValueOrDefault("site_name")));
        Link("rule_set", Set);
        return ConclusionText.Phrase(TextTable.Conclusion, kind, text) is { } phrase && Fill(phrase, values) is { Count: > 0 } said ? said : [new(kind)];
    }

    private static LogEvent Conclude(string key, ConclusionKind kind, string text, ConclusionObjectKind about, IReadOnlyDictionary<string, string>? args, ConclusionEnd? ended = null) =>
        Line(about switch
        {
            ConclusionObjectKind.Node or ConclusionObjectKind.Group or ConclusionObjectKind.Subscription => LogKind.Node,
            ConclusionObjectKind.RuleSet => LogKind.RuleSet,
            ConclusionObjectKind.Endpoint => LogKind.Tailscale,
            ConclusionObjectKind.Device => LogKind.Config,
            _ => LogKind.System,
        }, key, With("headline", Headline(kind.Name(), text, args)).Put("ended", ended is { } end ? Words.Text(TextTable.ConclusionEnd, end.Name()) : null)) with { About = about };

    private static LogEvent Attention<T>(string key, T item, string? ended = null) where T : class
    {
        var (kind, text, args) = ConclusionText.Flatten(JsonSerializer.SerializeToElement(item, Wire.Options));
        return Line(kind switch
        {
            "rule_set_empty" => LogKind.RuleSet,
            "managed_failed" => LogKind.Config,
            _ when kind.StartsWith("tailscale_", StringComparison.Ordinal) => LogKind.Tailscale,
            _ when kind.StartsWith("node_", StringComparison.Ordinal) || kind.StartsWith("group_", StringComparison.Ordinal) || kind.StartsWith("subscription_", StringComparison.Ordinal) => LogKind.Node,
            _ => LogKind.System,
        }, key, With("headline", Headline(kind, text, args)).Put("ended", ended), Facts(("详情", ConclusionText.Detail(kind, text, args)))) with
        {
            About = kind.StartsWith("subscription_", StringComparison.Ordinal) ? ConclusionObjectKind.Subscription : kind.StartsWith("group_", StringComparison.Ordinal) ? ConclusionObjectKind.Group : null,
        };
    }

    private static LogEvent Observation(PathObservation o, string key)
    {
        string fact = o.Fact switch
        {
            PathFact.Ipv6Unreachable => "ipv6_unreachable", PathFact.SuspectDns => "suspect_dns", PathFact.QuicUnreachable => "quic_unreachable",
            PathFact.MtuBlackhole => "mtu_blackhole", PathFact.CaptivePortal => "captive_portal", _ => Case(o.Fact),
        };
        var path = o.Path as ObservationPath.Node;
        IReadOnlyList<LogPart> subject = path is null ? [] : [Out(path.Tag), new(" ")];
        return Line(o.Fact is PathFact.SuspectDns ? LogKind.Dns : path is null ? LogKind.System : LogKind.Node, key, With("fact", [.. subject, .. Headline(fact, "", null)]));
    }

    private static LogEvent Finding(InsightFinding f, bool ended)
    {
        IReadOnlyList<LogPart> subject = f.Cause switch
        {
            { Kind: InsightCauseKind.Outbound, Outbound: { } name } => ConclusionText.Cause(f) is { } phrase ? Fill(phrase, With("outbound", Out(name))) : [Out(name)],
            { Kind: InsightCauseKind.Service, Service: { } name } => [Site(name, f.Cause.SiteName)],
            { Kind: InsightCauseKind.LocalNetwork } => [new("本地网络")],
            { Kind: InsightCauseKind.Dns } => [Net(f.Network), new(" DNS")],
            _ => [new(Words.Kind(ConclusionObjectKind.Network) + " "), Net(f.Network)],
        };
        var kind = f.Cause is { Kind: InsightCauseKind.Outbound, Outbound: not null } ? LogKind.Node : LogKind.System;
        string slower = string.Join(L.Get("ListSeparator"), (f.SlowerStages ?? []).Select(Words.Stage)), failing = string.Join(L.Get("ListSeparator"), (f.FailureStages ?? []).Select(s => Words.Text(TextTable.Stage, s.Name())));
        var facts = Facts((Words.Text(TextTable.Conclusion, "slower"), slower), ("失败", failing), ("依据", $"{f.Evidence.Count} 组"));
        ConclusionObjectKind? about = f.Cause is { Kind: InsightCauseKind.Service, Service: not null } ? ConclusionObjectKind.Site : null;
        if (ended) return new(kind, Say("insight_finding_ended", With("subject", subject).Put("end", End(f))), facts) { About = about };
        var said = Say("insight_finding_started", With("subject", subject).Put("states", string.Join(L.Get("ListSeparator"), f.States.Select(s => Words.State(s.Name())))));
        return new(kind, After(said, slower.Length > 0 ? slower : failing), facts) { About = about };
    }

    /// <summary>`延迟已恢复`, `失败率样本不足，停止判断`.</summary>
    private static string End(InsightFinding f)
    {
        // What became of its figures is told with the one that took its place.
        if (f.Ended == InsightEnd.Superseded) return Words.Text(TextTable.ConclusionEnd, "superseded");
        var figures = new List<string>();
        if (f.States.Contains(InsightState.Slower)) figures.Add("延迟");
        if (f.States.Contains(InsightState.FailingMore)) figures.Add("失败率");
        if (f.States.Contains(InsightState.Lossy)) figures.Add(Words.State(InsightState.Lossy.Name()));
        return string.Join("和", figures) + f.Ended switch
        {
            InsightEnd.Recovered => Words.Text(TextTable.ConclusionEnd, "recovered"),
            InsightEnd.NoSamples => "样本不足，停止判断",
            _ => "判断结束，原因未知",
        };
    }

    // The problems, each a phrase around what went wrong

    /// <summary>The name of a union's case this version does not know.</summary>
    private static string Case(object value) => value is IUnknownCase { Json: var json } && json.TryGetProperty("kind", out var kind) ? kind.GetString() ?? "" : "";

    private static LogEvent Problem(LogKind kind, string key, string what, params (string, string?)[] facts) => Line(kind, key, With(key == "lifecycle" ? "step" : "what", what), Facts(facts));
    private static LogEvent Problem(LogKind kind, string key, LogPart[] what, params (string, string?)[] facts) => Line(kind, key, With("what", what), Facts(facts));

    private static LogEvent State(StateProblem p)
    {
        string store = p.Name is { } name && p.Store is StateStore.SubscriptionRetry or StateStore.RuleSetRetry && p.Name is { Length: > 0 }
            ? Words.Whose($"{(p.Store == StateStore.SubscriptionRetry ? Words.Subscription : Words.RuleSet)} {p.Name}", "重试时间") : Words.Word("state_store", p.Store.Name());
        string what = p switch
        {
            { Problem: StateProblemKind.Unreadable, Entry: { } entry } => $"{Words.Word("state_store.overlays")} {entry} 读不了，已忽略",
            { Problem: StateProblemKind.UnsupportedVersion, Version: { } version } => Glue(store, $"是第 {version} 版格式，已忽略"),
            { Problem: StateProblemKind.SaveFailed } => Glue(store, "没能保存"),
            _ => Glue(store, "读不了，已忽略"),
        };
        return Problem(LogKind.System, "state_problem", what, ("错误", p.Error));
    }

    private static LogEvent Config(ConfigProblem p)
    {
        LogEvent Say(string what, params (string, string?)[] facts) => Problem(LogKind.Config, "config_problem", what, facts);
        return p switch
        {
            ConfigProblem.FilesNotReloaded x => Say("本地文件没能重新读取，沿用上一版", ("错误", x.Error)),
            ConfigProblem.ExpiryFailed x => Say("到期的临时修改没能移除，稍后重试", ("错误", x.Error)),
            ConfigProblem.ProfileFallback x => Say(x.Cause switch
            {
                ProfileFallbackCause.InvalidName => "保存的配置名无效，改用默认配置",
                ProfileFallbackCause.Missing => $"配置{(x.Profile is { } gone ? $" {gone} " : "")}已不在，改用默认配置",
                _ => "保存的配置选择读不了，改用默认配置",
            }, ("错误", x.Error), ("删除失败", x.RemoveError)),
            ConfigProblem.ConversionSkipped x => Say($"配置 {x.Profile} 不是有效的 JSONC，转换时跳过"),
            ConfigProblem.DeviceDiffers x => Say(Words.Whose($"配置 {x.Profile}", $"本机设置和 {x.Selected} 不同，没有保留")),
            ConfigProblem.ServiceDeviceKept x => Say($"沿用服务的本机设置，配置 {x.Profile} 里的没有保留"),
            _ => Say(Case(p)),
        };
    }

    private static LogEvent Resource(ResourceProblem p)
    {
        LogEvent Say(LogKind kind, LogPart[] what, params (string, string?)[] facts) => Problem(kind, "resource_problem", what, facts);
        LogPart[] About(string set, string what) => [new(Words.RuleSet + " "), Set(set), new(" " + what)];
        return p switch
        {
            ResourceProblem.RulesSkipped x => Say(LogKind.RuleSet, About(x.Name, $"跳过 {x.Skipped.Values.Aggregate(0UL, (a, b) => a + b)} 条"), ("识别", $"{x.Recognized} 条"),
                ("跳过", string.Join(L.Get("ListSeparator"), x.Skipped.OrderBy(s => s.Key, StringComparer.Ordinal).Select(s => $"{s.Key} {s.Value}"))), ("忽略 no-resolve", Some(x.NoResolve))),
            ResourceProblem.NodesSkipped x => Say(LogKind.Node, [new($"{Words.Subscription} {x.Name} 跳过 {x.Count} 个{Words.Node}，{Words.Skipped(x.Cause)}")], ("例子", x.Example)) with { About = ConclusionObjectKind.Subscription },
            ResourceProblem.CacheUnusable { Resource: CachedResource.RuleSet } x => Say(LogKind.RuleSet, About(x.Name ?? "", "缓存不能用，重新完整下载"), (L.Get("Reason"), ReasonText.Of(x.Reason)), ("错误", x.Error)),
            ResourceProblem.CacheUnusable x => Say(LogKind.System, [new("服务目录缓存不能用，重新下载")], (L.Get("Reason"), ReasonText.Of(x.Reason)), ("错误", x.Error)),
            ResourceProblem.CacheRestored x => Say(LogKind.RuleSet, About(x.Name, "已重新完整下载"), (L.Get("Reason"), ReasonText.Of(x.Reason))),
            ResourceProblem.ServiceCatalogFailed x => Say(LogKind.System, [new("服务目录更新失败，稍后重试")], (L.Get("Reason"), ReasonText.Of(x.Reason.Code, x.Reason.Params, x.Error))),
            ResourceProblem.ServiceCatalogUrl x => Say(LogKind.System, [new("服务目录地址无效")], ("地址", x.Url), ("错误", x.Error)),
            _ => Say(LogKind.System, [new(Case(p))]),
        };
    }

    private static LogEvent Routing(RoutingProblem p)
    {
        LogEvent Say(LogKind kind, LogPart[] what, params (string, string?)[] facts) => Problem(kind, "routing_problem", what, facts);
        return p switch
        {
            RoutingProblem.FlowLimit x => Say(LogKind.System, [new($"连接数到了上限 {x.Limit}，拒绝新连接")]),
            RoutingProblem.ResolveFailed x => Say(LogKind.Dns, [new($"分流时解析 {x.Name} 失败")], (L.Get("Reason"), ReasonText.Of(x.Reason.Code, x.Reason.Params, Failure(x.Category)))),
            RoutingProblem.UdpUnsupported x => Say(LogKind.Node, [Out(x.Outbound), new($" 不支持 UDP，丢弃发往 {x.Destination} 的数据包")]),
            RoutingProblem.UdpFailed x => Say(LogKind.Node, [new($"UDP 发不出去，丢弃发往 {x.Destination} 的数据包")], (L.Get("Reason"), Failure(x.Category))),
            RoutingProblem.DirectRetry x => Say(LogKind.System, [new($"{x.Request} 失败，{Words.Direct}再试一次")], (L.Get("Reason"), ReasonText.Phrase(x.Cause, null) ?? x.Cause)),
            RoutingProblem.DnsSelfAnswer x => Say(LogKind.Dns, [new($"当前网络 DNS 答了隧道地址 {x.Address}，已拒绝")]),
            _ => Say(LogKind.System, [new(Case(p))]),
        };
    }

    private static LogEvent System(SystemProblem p)
    {
        LogEvent Say(string what, params (string, string?)[] facts) => Problem(LogKind.System, "system_problem", what, facts);
        return p switch
        {
            SystemProblem.LeftoverReverted x => Say("已撤销上次遗留的系统改动", ("改动", x.Change)),
            SystemProblem.LeftoverFailed x => Say("上次遗留的系统改动没能撤销", ("改动", x.Change), ("错误", x.Error)),
            SystemProblem.PfReferenceKept => Say("pf 的启用引用可能留到重启"),
            SystemProblem.SystemProxyFailed x => Say($"没能设置{Words.SystemProxy}", ("错误", x.Error)),
            SystemProblem.SystemProxyRestoreFailed x => Say($"没能恢复{Words.SystemProxy}", ("错误", x.Error)),
            SystemProblem.BypassRoutesFailed x => Say($"没能设置绕开 {Words.Tun} 的路由", ("错误", x.Error)),
            SystemProblem.BlockWhenDownFailed x => Say("没能设置崩溃时断网", ("错误", x.Error)),
            SystemProblem.RedemptionRoutesFailed x => Say("FakeIP 退场路由没能更新", ("错误", x.Error)),
            SystemProblem.BatchIoDisabled x => Say($"{(x.Socket == BatchSocket.Quic ? "QUIC" : x.Interface is { Length: > 0 } name ? name : Words.Tun)} 改为逐包收发", ("调用", x.Operation), ("错误", x.Error)),
            SystemProblem.RoutingLoop x => Say($"自己的连接绕回 {Words.Tun} 入站 {x.Inbound}，已丢弃", ("协议", x.Network.ToUpperInvariant()), ("来源", x.Source), ("目标", x.Destination)),
            _ => Say(Case(p)),
        };
    }

    private static LogEvent Control(ControlProblem p)
    {
        LogEvent Say(string what, params (string, string?)[] facts) => Problem(LogKind.System, "control_problem", what, facts);
        return p switch
        {
            ControlProblem.HttpFailed x => Say(x.Kept ? "控制接口的 HTTP 端口没能更改，沿用原端口" : "控制接口的 HTTP 端口没能启动", ("错误", x.Error)),
            ControlProblem.UnixUserUnknown x => Say($"本机用户 {x.User} 不存在，不能用控制接口", ("错误", x.Error)),
            ControlProblem.CertificateKept x => Say($"HTTP 端口 {x.Listen} 的证书读不了，沿用当前证书", ("错误", x.Error)),
            ControlProblem.Plaintext x => Say($"HTTP 端口 {x.Listen} 对外开放，没有 TLS"),
            _ => Say(Case(p)),
        };
    }

    private static LogEvent Routes(RoutesChange r)
    {
        LogEvent Say(string what, params (string, string?)[] facts) => Problem(LogKind.System, "routes_changed", what, facts);
        static string List(IReadOnlyList<string>? list, bool ipv6) =>
            string.Join(L.Get("ListSeparator"), ipv6 ? [.. list ?? [], "全局 IPv6"] : list ?? []) is { Length: > 0 } s ? s : "无";
        var closed = ("关闭连接", r.Closed > 0 ? $"{r.Closed} 条" : null);
        return r.Change switch
        {
            RoutesChangeKind.Interface => Say((r.Previous, r.Current) switch
            {
                (null, null) => "默认网卡断开",
                ({ } was, null) => $"默认网卡 {was.Name} 断开",
                (null, { } now) => $"默认网卡换成 {now.Name}",
                ({ } was, { } now) when was.Name == now.Name => TextTable.Fill(TextTable.Event["routes_changed/gateway"], new Dictionary<string, string> { ["interface"] = now.Name }),
                ({ } was, { } now) => $"默认网卡从 {was.Name} 换成 {now.Name}",
            }, ("网关", r.Current?.Gateway), closed),
            RoutesChangeKind.Address => Say(r.Current is { } now ? $"{now.Name} 的地址变了" : "默认网卡的地址变了",
                ("之前", List(r.PreviousAddresses, r.PreviousGlobalIpv6)), (L.Get("Now"), List(r.Addresses, r.GlobalIpv6)), closed),
            _ => Say("系统报告网络变化"),
        };
    }

    private static LogEvent Step(Lifecycle step)
    {
        LogEvent System(string what, params (string, string?)[] facts) => Problem(LogKind.System, "lifecycle", what, facts);
        LogEvent Config(string what, params (string, string?)[] facts) => Problem(LogKind.Config, "lifecycle", what, facts);
        return step switch
        {
            Lifecycle.Started x => System($"Rivulet {x.Build} 启动", ("配置文件", x.Config), ("控制接口", x.ControlSocket)),
            Lifecycle.Stopping x => System($"收到 {x.Signal}，正在停止"),
            Lifecycle.Stopped => System(L.Get("Stopped")),
            Lifecycle.Draining x => System($"等 {x.Open} 条连接结束", ("最多等", L.F("Seconds", x.TimeoutS))),
            Lifecycle.ClosingFlows x => System((x.Cause switch
            {
                ClosingCause.Timeout => "等待超时", ClosingCause.HandoverTimeout => "交接等待超时", _ => x.Signal is { } signal ? $"收到 {signal}" : "收到信号",
            }) + $"，关掉剩下的 {x.Open} 条连接"),
            Lifecycle.TookOver => System("接手完成，开始接受连接"),
            Lifecycle.HandedOver => System("交接完成，连接都已结束"),
            Lifecycle.ReloadIgnored => System("已交接给新进程，忽略重新读取"),
            Lifecycle.Reloading x => Config("重新读取配置", ("配置文件", x.Config)),
            Lifecycle.Reloaded => Config("重新读取配置"),
            Lifecycle.ReloadFailed x => Config("重新读取配置失败：" + x.Cause switch { ReloadFailure.Read => Words.Reason("resource.read"), ReloadFailure.Invalid => "配置有错", _ => "应用失败" }
                + (x.Keeping is null ? "" : "，沿用原配置"), ("配置文件", x.Config), ("错误", x.Error)),
            Lifecycle.UpgradeStarting x => System("开始升级", ("新程序", x.Binary)),
            Lifecycle.UpgradeSpawned x => System("新进程已启动", ("进程", $"{x.Pid}")),
            Lifecycle.UpgradeTookOver x => System($"升级完成，{x.Build}", ("用时", $"{x.ElapsedMs} ms"), ("待结束连接", $"{x.DrainingValue}"), ("其中 " + Words.Tun, $"{x.Tun}"), ("最多等", L.F("Seconds", x.DrainTimeoutS))),
            Lifecycle.UpgradeFailed x => System("升级失败，本进程继续运行", ("错误", x.Error)),
            Lifecycle.ControlStopped x => System(x.Error is null ? "控制接口已停止" : "控制接口出错，停止运行", ("错误", x.Error)),
            Lifecycle.LogLevelChanged x => System($"日志级别从{LogLines.Label(x.From)}换成{LogLines.Label(x.To)}"),
            Lifecycle.NoSleepNotification x => System("收不到睡眠通知，改看时钟", (L.Get("Reason"), x.Reason)),
            Lifecycle.NetworkWatchLimited x => System($"没有 {Words.Tun} 入站时察觉不到网络变化", (L.Get("Reason"), x.Error)),
            Lifecycle.HandoverTunMissing x => System($"交接来的 {Words.Tun} 入站 {x.Inbound} 已不在配置里"),
            Lifecycle.HandoverUnconfirmed x => System("没能通知旧进程接手完成", ("错误", x.Error)),
            Lifecycle.UpgradeResumed => System("升级没有完成，本进程继续运行"),
            Lifecycle.UpdateRestarting x => System("新内核不能原地交接，改为重启", (L.Get("Reason"), x.Error)),
            _ => System(Case(step)),
        };
    }
}
