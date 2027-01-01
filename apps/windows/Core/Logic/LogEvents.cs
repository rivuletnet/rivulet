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
        LogKind.Config => L.Get("Configuration"), LogKind.Node => L.Get("NodesAndSelectors"), LogKind.RuleSet => Words.RuleSet, LogKind.Tailscale => "Tailscale", LogKind.Dns => "DNS",
        LogKind.System => L.Get("SystemAndService"), _ => L.Get("Other"),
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
    public static string? Who(string? actor, string? account = null) => !string.IsNullOrEmpty(account) ? L.Get("Panel") : actor switch
    {
        // The source says it already: the subscription brought it.
        null or "" or "managed provider" => null,
        "startup" => L.Get("Start"),
        "expiry" => L.Get("Expires"),
        "SIGHUP" => L.Get("CommandLine"),
        _ when actor == "App" || actor.EndsWith(" App", StringComparison.Ordinal) => "App",
        _ when actor.StartsWith("rivulet ", StringComparison.Ordinal) => L.Get("CommandLine"),
        _ when actor.StartsWith("rollback to ", StringComparison.Ordinal) => L.Get("Rollback"),
        _ => AgentText.Known(actor) ?? actor,
    };

    /// <summary>What made a generation of the configuration.</summary>
    public static string? Origin(HistorySource? source, string? actor, string? account) => source switch
    {
        HistorySource.Startup or HistorySource.StartupChanged => L.Get("Start"),
        HistorySource.ManagedUpdate => Words.Subscription,
        HistorySource.Conversion => L.Get("Import"),
        HistorySource.FollowUpdate => L.Get("FollowedConfigurationUpdate"),
        HistorySource.Device => L.Get("LocalSettings"),
        HistorySource.Write => Who(actor, account) ?? L.Get("WriteToFile"),
        HistorySource.ProfileSwitch => L.Get("SwitchConfiguration"),
        HistorySource.Rollback => L.Get("Rollback"),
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
            Facts((L.Get("Source"), d.Source), (L.Get("Inbound"), d.Inbound), (L.Get("ConnectionLabel"), $"#{d.Id}"))),
        Event.FlowClosed { Data: var d } => Line(LogKind.Node, "flow_closed", With("id", $"{d.Id}").Put("outbound", Out(d.Route.Outbound)),
            Facts((Words.Upload, Format.Bytes(d.UploadedBytes)), (Words.Download, Format.Bytes(d.DownloadedBytes)), (L.Get("Error"), d.Error is null ? null : ReasonText.Of(d.Code, d.Params, d.Error)))),
        Event.FlowRejected { Data: var d } => Line(LogKind.Node, "flow_rejected", With("destination", d.Destination),
            Facts((L.Get("Source"), d.Source), (L.Get("Inbound"), d.Inbound), (L.Get("Reason"), ReasonText.Of(d.Code, d.Params, d.Reason)))),
        Event.ConfigApplied { Data: var d } => new(LogKind.Config, After(Say("config_applied"), Origin(d.Source, d.Actor, d.Account)),
            Facts((L.Get("Initiator"), Who(d.Actor, d.Account)), (L.Get("Accounts"), d.Account))),
        Event.ProfileChanged { Data: var d } => Line(LogKind.Config, "profile_changed", With("name", d.Name)),
        Event.ProfileListChanged => Line(LogKind.Config, "profile_list_changed"),
        Event.AgentChanges => Line(LogKind.Config, "agent_changes"),
        Event.ComponentError { Data: var d } => Line(LogKind.Node, "component_error", With("name", Out(d.Name)).Put("error", Failure(d.Category)),
            Facts((L.Get("Destination"), d.Target), (L.Get("Reason"), ReasonText.Of(d.Code, d.Params, Failure(d.Category))))),
        Event.ComponentRebuilt { Data: var d } => Rebuilt(d),
        Event.SelectorChanged { Data: var d } => new(LogKind.Node,
            After(Say("selector_changed", With("group", Group(d.Group)).Put("member", Out(d.Member))), d.Replaced is { } gone ? L.F("IsNoLongerAvailable", gone) : null), []) { About = ConclusionObjectKind.Group },
        Event.GroupSwitched { Data: { Network: Network.Udp, Member: null, Code: not null } d } =>
            new(LogKind.Node, [new(ReasonText.Of(d.Code, d.Params, d.Group))], []) { About = ConclusionObjectKind.Group },
        Event.GroupSwitched { Data: var d } => new(LogKind.Node, After(Say(d.Previous is null ? "group_switched" : "group_switched/from",
            With("group", Group(d.Group)).Put("previous", d.Previous is { } was ? Out(was) : default(LogPart) with { Text = "" }).Put("member", d.Member is { } now ? Out(now) : new("—"))
                .Put("reason", Words.Word("group_switch_reason", d.Reason.Name()))), d.Network == Network.Udp ? "UDP" : null), []) { About = ConclusionObjectKind.Group },
        Event.LatencyTested { Data: { Error: { } failed } d } => Line(LogKind.Node, "latency_tested/failed", With("outbound", Out(d.Outbound)),
            Facts((L.Get("Reason"), ReasonText.Of(failed.Code, failed.Params, failed.Message)), (L.Get("URL"), d.Url))),
        Event.LatencyTested { Data: var d } => Line(LogKind.Node, "latency_tested",
            With("outbound", Out(d.Outbound)).Put("latency", (d.UnifiedMs ?? d.ColdMs) is { } ms ? $"{ms} {L.Get("Millisecond")}" : "—"),
            Facts((L.Get("NewConnection"), d.ColdMs is { } cold ? $"{cold} {L.Get("Millisecond")}" : null), (L.Get("URL"), d.Url))),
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
            Facts((L.Get("PriorShortSleeps"), d.ShortSleeps > 0 ? L.Count("Times", d.ShortSleeps) : null))),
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
            Facts((L.Get("Error"), d.Error is null ? null : ReasonText.Of(d.Code, d.Params, d.Error)))),
        Event.TaildropReceived { Data: var d } => Line(LogKind.Tailscale, "taildrop_received", With("from", Peer(d.From)).Put("filename", d.Filename), Facts((L.Get("Size"), Format.Bytes(d.Size)))),
        Event.TaildropSending { Data: var d } => Line(LogKind.Tailscale,
            d.State is TaildropSendState.Done or TaildropSendState.Failed or TaildropSendState.Canceled ? "taildrop_sending/" + d.State.Name() : "taildrop_sending",
            With("target", Peer(d.Target)).Put("filename", d.Filename), Facts((L.Get("Size"), Format.Bytes(d.Size)), (L.Get("Reason"), d.Error is null ? null : ReasonText.Of(d.Code, d.Params, d.Error)))),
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
        }, key, With("headline", Headline(kind, text, args)).Put("ended", ended), Facts((L.Get("Details"), ConclusionText.Detail(kind, text, args)))) with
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
            { Kind: InsightCauseKind.LocalNetwork } => [new(L.Get("LocalNetwork"))],
            { Kind: InsightCauseKind.Dns } => [Net(f.Network), new(" DNS")],
            _ => [new(Words.Kind(ConclusionObjectKind.Network) + " "), Net(f.Network)],
        };
        var kind = f.Cause is { Kind: InsightCauseKind.Outbound, Outbound: not null } ? LogKind.Node : LogKind.System;
        string slower = string.Join(L.Get("ListSeparator"), (f.SlowerStages ?? []).Select(Words.Stage)), failing = string.Join(L.Get("ListSeparator"), (f.FailureStages ?? []).Select(s => Words.Text(TextTable.Stage, s.Name())));
        var facts = Facts((Words.Text(TextTable.Conclusion, "slower"), slower), (L.Get("Failed"), failing), (L.Get("Evidence"), L.F("GroupName", f.Evidence.Count)));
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
        if (f.States.Contains(InsightState.Slower)) figures.Add(L.Get("Latency"));
        if (f.States.Contains(InsightState.FailingMore)) figures.Add(L.Get("FailureRate"));
        if (f.States.Contains(InsightState.Lossy)) figures.Add(Words.State(InsightState.Lossy.Name()));
        return string.Join(L.Get("And"), figures) + (L.Language == "zh" || figures.Count == 0 ? "" : " · ") + f.Ended switch
        {
            InsightEnd.Recovered => Words.Text(TextTable.ConclusionEnd, "recovered"),
            InsightEnd.NoSamples => L.Get("TooFewSamplesToContinueTheAssessment"),
            _ => L.Get("AssessmentEndedForAnUnknownReason"),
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
            ? Words.Whose($"{(p.Store == StateStore.SubscriptionRetry ? Words.Subscription : Words.RuleSet)} {p.Name}", L.Get("RetryTime")) : Words.Word("state_store", p.Store.Name());
        string what = p switch
        {
            { Problem: StateProblemKind.Unreadable, Entry: { } entry } => L.F("CannotReadIgnored", Words.Word("state_store.overlays"), entry),
            { Problem: StateProblemKind.UnsupportedVersion, Version: { } version } => Glue(store, L.F("FormatVersionIgnored", version)),
            { Problem: StateProblemKind.SaveFailed } => Glue(store, L.Get("CouldNotSave")),
            _ => Glue(store, L.Get("UnreadableIgnored")),
        };
        return Problem(LogKind.System, "state_problem", what, (L.Get("Error"), p.Error));
    }

    private static LogEvent Config(ConfigProblem p)
    {
        LogEvent Say(string what, params (string, string?)[] facts) => Problem(LogKind.Config, "config_problem", what, facts);
        return p switch
        {
            ConfigProblem.FilesNotReloaded x => Say(L.Get("CannotReloadTheLocalFileKeepingThe"), (L.Get("Error"), x.Error)),
            ConfigProblem.ExpiryFailed x => Say(L.Get("CouldNotRemoveExpiredTemporaryChangesWill"), (L.Get("Error"), x.Error)),
            ConfigProblem.ProfileFallback x => Say(x.Cause switch
            {
                ProfileFallbackCause.InvalidName => L.Get("InvalidSavedConfigurationNameUsingTheDefault"),
                ProfileFallbackCause.Missing => L.F("ConfigurationNoLongerExistsUsingTheDefault", (x.Profile is { } gone ? $" {gone} " : "")),
                _ => L.Get("CannotReadTheSavedSelectionUsingThe"),
            }, (L.Get("Error"), x.Error), (L.Get("DeleteFailed"), x.RemoveError)),
            ConfigProblem.ConversionSkipped x => Say(L.F("ConfigurationIsNotValidJSONCSkippingConversion", x.Profile)),
            ConfigProblem.DeviceDiffers x => Say(Words.Whose(L.F("NamedConfiguration", x.Profile), L.F("LocalSettingsDifferFromAndWereNot", x.Selected))),
            ConfigProblem.ServiceDeviceKept x => Say(L.F("KeptTheServiceSLocalSettingsAnd", x.Profile)),
            _ => Say(Case(p)),
        };
    }

    private static LogEvent Resource(ResourceProblem p)
    {
        LogEvent Say(LogKind kind, LogPart[] what, params (string, string?)[] facts) => Problem(kind, "resource_problem", what, facts);
        LogPart[] About(string set, string what) => [new(Words.RuleSet + " "), Set(set), new(" " + what)];
        return p switch
        {
            ResourceProblem.RulesSkipped x => Say(LogKind.RuleSet, About(x.Name, L.F("SkippedEntries", x.Skipped.Values.Aggregate(0UL, (a, b) => a + b))), (L.Get("Recognized"), L.Count("Entry", x.Recognized)),
                (L.Get("SkippedLabel"), string.Join(L.Get("ListSeparator"), x.Skipped.OrderBy(s => s.Key, StringComparer.Ordinal).Select(s => $"{s.Key} {s.Value}"))), (L.Get("IgnoredNoResolve"), Some(x.NoResolve))),
            ResourceProblem.NodesSkipped x => Say(LogKind.Node, [new(L.F("SkippedResources", Words.Subscription, x.Name, x.Count, Words.Node, Words.Skipped(x.Cause)))], (L.Get("SampleLabel"), x.Example)) with { About = ConclusionObjectKind.Subscription },
            ResourceProblem.CacheUnusable { Resource: CachedResource.RuleSet } x => Say(LogKind.RuleSet, About(x.Name ?? "", L.Get("InvalidCacheDownloadingAFreshCopy")), (L.Get("Reason"), ReasonText.Of(x.Reason)), (L.Get("Error"), x.Error)),
            ResourceProblem.CacheUnusable x => Say(LogKind.System, [new(L.Get("InvalidServiceCatalogCacheDownloadingAgain"))], (L.Get("Reason"), ReasonText.Of(x.Reason)), (L.Get("Error"), x.Error)),
            ResourceProblem.CacheRestored x => Say(LogKind.RuleSet, About(x.Name, L.Get("DownloadedAFreshCopy")), (L.Get("Reason"), ReasonText.Of(x.Reason))),
            ResourceProblem.ServiceCatalogFailed x => Say(LogKind.System, [new(L.Get("ServiceCatalogUpdateFailedWillRetryLater"))], (L.Get("Reason"), ReasonText.Of(x.Reason.Code, x.Reason.Params, x.Error))),
            ResourceProblem.ServiceCatalogUrl x => Say(LogKind.System, [new(L.Get("InvalidServiceCatalogURL"))], (L.Get("Address"), x.Url), (L.Get("Error"), x.Error)),
            _ => Say(LogKind.System, [new(Case(p))]),
        };
    }

    private static LogEvent Routing(RoutingProblem p)
    {
        LogEvent Say(LogKind kind, LogPart[] what, params (string, string?)[] facts) => Problem(kind, "routing_problem", what, facts);
        return p switch
        {
            RoutingProblem.FlowLimit x => Say(LogKind.System, [new(L.F("ConnectionLimitReachedRejectingNewConnections", x.Limit))]),
            RoutingProblem.ResolveFailed x => Say(LogKind.Dns, [new(L.F("FailedToResolveDuringRouting", x.Name))], (L.Get("Reason"), ReasonText.Of(x.Reason.Code, x.Reason.Params, Failure(x.Category)))),
            RoutingProblem.UdpUnsupported x => Say(LogKind.Node, [Out(x.Outbound), new(L.F("DoesNotSupportUDPDroppingPacketsTo", x.Destination))]),
            RoutingProblem.UdpFailed x => Say(LogKind.Node, [new(L.F("CannotSendUDPDroppingPacketsTo", x.Destination))], (L.Get("Reason"), Failure(x.Category))),
            RoutingProblem.DirectRetry x => Say(LogKind.System, [new(L.F("FailedRetryingVia", x.Request, Words.Direct))], (L.Get("Reason"), ReasonText.Phrase(x.Cause, null) ?? x.Cause)),
            RoutingProblem.DnsSelfAnswer x => Say(LogKind.Dns, [new(L.F("RejectedTunnelAddressReturnedByTheCurrent", x.Address))]),
            _ => Say(LogKind.System, [new(Case(p))]),
        };
    }

    private static LogEvent System(SystemProblem p)
    {
        LogEvent Say(string what, params (string, string?)[] facts) => Problem(LogKind.System, "system_problem", what, facts);
        return p switch
        {
            SystemProblem.LeftoverReverted x => Say(L.Get("RevertedSystemChangesLeftByThePrevious"), (L.Get("Changes"), x.Change)),
            SystemProblem.LeftoverFailed x => Say(L.Get("CouldNotRevertSystemChangesFromThe"), (L.Get("Changes"), x.Change), (L.Get("Error"), x.Error)),
            SystemProblem.PfReferenceKept => Say(L.Get("ThePfEnableReferenceMayPersistUntil")),
            SystemProblem.SystemProxyFailed x => Say(L.F("CouldNotSet", Words.SystemProxy), (L.Get("Error"), x.Error)),
            SystemProblem.SystemProxyRestoreFailed x => Say(L.F("CouldNotRestore", Words.SystemProxy), (L.Get("Error"), x.Error)),
            SystemProblem.BypassRoutesFailed x => Say(L.F("CouldNotSetARouteBypassing", Words.Tun), (L.Get("Error"), x.Error)),
            SystemProblem.BlockWhenDownFailed x => Say(L.Get("CouldNotEnableNetworkBlockingOnCrash"), (L.Get("Error"), x.Error)),
            SystemProblem.RedemptionRoutesFailed x => Say(L.Get("CouldNotUpdateTheFakeIPFallbackRoute"), (L.Get("Error"), x.Error)),
            SystemProblem.BatchIoDisabled x => Say(L.F("SwitchedToPerPacketIO", (x.Socket == BatchSocket.Quic ? "QUIC" : x.Interface is { Length: > 0 } name ? name : Words.Tun)), (L.Get("Call"), x.Operation), (L.Get("Error"), x.Error)),
            SystemProblem.RoutingLoop x => Say(L.F("DroppedOwnConnectionLoopingBackToInbound", Words.Tun, x.Inbound), (L.Get("Protocol"), x.Network.ToUpperInvariant()), (L.Get("Source"), x.Source), (L.Get("Destination"), x.Destination)),
            _ => Say(Case(p)),
        };
    }

    private static LogEvent Control(ControlProblem p)
    {
        LogEvent Say(string what, params (string, string?)[] facts) => Problem(LogKind.System, "control_problem", what, facts);
        return p switch
        {
            ControlProblem.HttpFailed x => Say(x.Kept ? L.Get("CannotChangeTheControlInterfaceHTTPPort") : L.Get("CannotStartTheControlInterfaceHTTPListener"), (L.Get("Error"), x.Error)),
            ControlProblem.UnixUserUnknown x => Say(L.F("LocalUserDoesNotExistAndCannot", x.User), (L.Get("Error"), x.Error)),
            ControlProblem.CertificateKept x => Say(L.F("CannotReadCertificateForHTTPPortKeeping", x.Listen), (L.Get("Error"), x.Error)),
            ControlProblem.Plaintext x => Say(L.F("HTTPPortIsPubliclyAccessibleWithoutTLS", x.Listen)),
            _ => Say(Case(p)),
        };
    }

    private static LogEvent Routes(RoutesChange r)
    {
        LogEvent Say(string what, params (string, string?)[] facts) => Problem(LogKind.System, "routes_changed", what, facts);
        static string List(IReadOnlyList<string>? list, bool ipv6) =>
            string.Join(L.Get("ListSeparator"), ipv6 ? [.. list ?? [], L.Get("GlobalIPv")] : list ?? []) is { Length: > 0 } s ? s : L.Get("None");
        var closed = (L.Get("CloseConnections"), r.Closed > 0 ? L.Count("Connection", r.Closed) : null);
        return r.Change switch
        {
            RoutesChangeKind.Interface => Say((r.Previous, r.Current) switch
            {
                (null, null) => L.Get("DefaultAdapterDisconnected"),
                ({ } was, null) => L.F("NamedAdapterDisconnected", was.Name),
                (null, { } now) => L.F("DefaultAdapterChangedTo", now.Name),
                ({ } was, { } now) when was.Name == now.Name => TextTable.Fill(TextTable.Event["routes_changed/gateway"], new Dictionary<string, string> { ["interface"] = now.Name }),
                ({ } was, { } now) => L.F("DefaultAdapterChangedFromTo", was.Name, now.Name),
            }, (L.Get("Gateway"), r.Current?.Gateway), closed),
            RoutesChangeKind.Address => Say(r.Current is { } now ? L.F("AddressChangedFor", now.Name) : L.Get("DefaultAdapterAddressChanged"),
                (L.Get("PreviousValue"), List(r.PreviousAddresses, r.PreviousGlobalIpv6)), (L.Get("Now"), List(r.Addresses, r.GlobalIpv6)), closed),
            _ => Say(L.Get("SystemReportedANetworkChange")),
        };
    }

    private static LogEvent Step(Lifecycle step)
    {
        LogEvent System(string what, params (string, string?)[] facts) => Problem(LogKind.System, "lifecycle", what, facts);
        LogEvent Config(string what, params (string, string?)[] facts) => Problem(LogKind.Config, "lifecycle", what, facts);
        return step switch
        {
            Lifecycle.Started x => System(L.F("RivuletStarted", x.Build), (L.Get("ConfigurationFile"), x.Config), (L.Get("ControlInterface"), x.ControlSocket)),
            Lifecycle.Stopping x => System(L.F("ReceivedStopping", x.Signal)),
            Lifecycle.Stopped => System(L.Get("Stopped")),
            Lifecycle.Draining x => System(L.Count("WaitingForConnectionToClose", x.Open), (L.Get("WaitLimit"), L.F("Seconds", x.TimeoutS))),
            Lifecycle.ClosingFlows x => System((x.Cause switch
            {
                ClosingCause.Timeout => L.Get("TimedOut"), ClosingCause.HandoverTimeout => L.Get("HandoverTimedOut"), _ => x.Signal is { } signal ? L.F("Received", signal) : L.Get("SignalReceived"),
            }) + L.F("ClosingRemainingConnections", x.Open)),
            Lifecycle.TookOver => System(L.Get("HandoverCompleteAcceptingConnections")),
            Lifecycle.HandedOver => System(L.Get("HandoverCompleteAllConnectionsClosed")),
            Lifecycle.ReloadIgnored => System(L.Get("HandedOverToTheNewProcessIgnoring")),
            Lifecycle.Reloading x => Config(L.Get("ReloadingConfiguration"), (L.Get("ConfigurationFile"), x.Config)),
            Lifecycle.Reloaded => Config(L.Get("ReloadingConfiguration")),
            Lifecycle.ReloadFailed x => Config(L.Get("ConfigurationReloadFailed") + x.Cause switch { ReloadFailure.Read => Words.Reason("resource.read"), ReloadFailure.Invalid => L.Get("InvalidConfiguration"), _ => L.Get("CouldNotApply") }
                + (x.Keeping is null ? "" : L.Get("KeepingThePreviousConfiguration")), (L.Get("ConfigurationFile"), x.Config), (L.Get("Error"), x.Error)),
            Lifecycle.UpgradeStarting x => System(L.Get("StartingUpgrade"), (L.Get("NewExecutable"), x.Binary)),
            Lifecycle.UpgradeSpawned x => System(L.Get("NewProcessStarted"), (L.Get("Process"), $"{x.Pid}")),
            Lifecycle.UpgradeTookOver x => System(L.F("UpgradeComplete", x.Build), (L.Get("Elapsed"), $"{x.ElapsedMs} {L.Get("Millisecond")}"), (L.Get("DrainingConnections"), $"{x.DrainingValue}"), (L.Get("Including") + Words.Tun, $"{x.Tun}"), (L.Get("WaitLimit"), L.F("Seconds", x.DrainTimeoutS))),
            Lifecycle.UpgradeFailed x => System(L.Get("UpgradeFailedCurrentProcessStillRunning"), (L.Get("Error"), x.Error)),
            Lifecycle.ControlStopped x => System(x.Error is null ? L.Get("ControlInterfaceStopped") : L.Get("ControlInterfaceErrorStopping"), (L.Get("Error"), x.Error)),
            Lifecycle.LogLevelChanged x => System(L.F("LogLevelChangedFromTo", LogLines.Label(x.From), LogLines.Label(x.To))),
            Lifecycle.NoSleepNotification x => System(L.Get("SleepNotificationsUnavailableUsingClockInstead"), (L.Get("Reason"), x.Reason)),
            Lifecycle.NetworkWatchLimited x => System(L.F("NetworkChangesCannotBeDetectedWithoutA", Words.Tun), (L.Get("Reason"), x.Error)),
            Lifecycle.HandoverTunMissing x => System(L.F("InheritedInboundIsNoLongerConfigured", Words.Tun, x.Inbound)),
            Lifecycle.HandoverUnconfirmed x => System(L.Get("CouldNotNotifyThePreviousProcessOf"), (L.Get("Error"), x.Error)),
            Lifecycle.UpgradeResumed => System(L.Get("UpgradeIncompleteCurrentProcessStillRunning")),
            Lifecycle.UpdateRestarting x => System(L.Get("NewCoreCannotTakeOverInPlace"), (L.Get("Reason"), x.Error)),
            _ => System(Case(step)),
        };
    }
}
