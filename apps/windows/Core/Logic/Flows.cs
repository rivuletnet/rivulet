using System.Net;
using System.Text.RegularExpressions;
using Rivulet.Control;

namespace Rivulet;

public enum FlowOutcome
{
    Active, Done, Failed, Refused,
    /// <summary>
    /// Refused at once for the app to go on over TCP, as QUIC does not get through that way.
    /// The app loses nothing, so it is no refusal to the reader.
    /// </summary>
    FellBack,
}

/// <summary>What a connection's ends are called: what a second of traffic leaves alone.</summary>
public sealed record FlowNames(LinkPoint Source, LinkPoint Site, LinkPoint Exit)
{
    private static readonly LinkPoint Refused = new(LinkKey.Refused, L.Get("BlockedFilter"));

    public static FlowNames Of(Flow f, FlowOutcome outcome)
    {
        string? program = f.App ?? (f.Process is { Length: > 0 } p ? p[(p.LastIndexOfAny(['/', '\\']) + 1)..] : null);
        var origin = f.Origin ?? (program is { } app ? new() { Key = app, Kind = FlowOriginKind.App } : new() { Key = "unknown", Kind = FlowOriginKind.System });
        string host = f.Domain ?? FlowRow.Split(f.Destination).Host;
        var site = f.Target?.Site ?? new SiteKey { Key = f.Target?.Key ?? f.RegistrableDomain ?? host };
        return new(LinkPoint.Of(origin), LinkPoint.Of(site), outcome == FlowOutcome.Refused && f.End?.Code != ReasonCode.DnsBlocked ? Refused : LinkPoint.Exit(f.Route.Outbound, Nodes.Label(f.Route.Outbound)));
    }
}

/// <summary>A connection as the list and the inspector show it, whichever record of the kernel's told of it.</summary>
public sealed partial record FlowRow
{
    public required Flow Flow { get; init; }
    public required FlowOutcome Outcome { get; init; }
    public required FlowNames Names { get; init; }
    /// <summary>Why it ended or was refused, in words.</summary>
    public string? Ending { get; init; }

    /// The detail of an error or an abrupt end after an answer. The latter
    /// does not change a completed flow into a failure.
    public string? Disconnect => Flow.End?.Error is { Length: > 0 } error
        ? ReasonText.Of(Flow.End.Code, Flow.End.Params, error)
        : Flow.Detail?.DroppedReason is { } why ? ReasonText.Of(why.Code, why.Params, Flow.Detail.Dropped ?? "") : Flow.Detail?.Dropped;

    public ulong Id => Flow.Id;
    /// <summary>Which record it is: the kernel counts from one again when it starts, and keeps what it recorded before.</summary>
    public string Key => $"{Flow.Id}@{Flow.StartedMs}";
    public bool Active => Outcome == FlowOutcome.Active;
    /// <summary>The DNS server blocks its name, as one that filters advertisements does: nothing failed.</summary>
    public bool Blocked => Flow.End?.Code == ReasonCode.DnsBlocked;
    /// <summary>It never got to move anything.</summary>
    public bool TurnedAway => Outcome is FlowOutcome.Refused or FlowOutcome.FellBack;
    public ulong Bytes => Flow.DownloadedBytes + Flow.UploadedBytes;
    public ulong RateNow => Flow.DownloadRate + Flow.UploadRate;

    /// <summary>The name and port it was asked for, or the address when no name is known.</summary>
    public string Target
    {
        get
        {
            var (host, port) = Split(Flow.Destination);
            string name = string.IsNullOrWhiteSpace(Flow.Domain) ? host : Flow.Domain;
            return port.Length == 0 ? name : (name.Contains(':') ? $"[{name}]" : name) + ":" + port;
        }
    }

    /// <summary>Where a test of what it asked for goes. A test connects over TCP: of what is carried by UDP, only a site over QUIC answers it too.</summary>
    public string? TestTarget => Flow.Network == Network.Tcp || Split(Target).Port == "443" ? Target : null;

    public string Host => Flow.Domain ?? Split(Flow.Destination).Host;

    public string Source => Names.Source.Title;
    /// <summary>What the targets are grouped by: one site for all domains that belong to it.</summary>
    public string Site => Names.Site.Title;
    public string Exit => Names.Exit.Title;

    public LinkPoint Of(FlowAxis axis) => axis switch { FlowAxis.Source => Names.Source, FlowAxis.Site => Names.Site, _ => Names.Exit };
    /// <summary>A site can also be asked for by one of its domains.</summary>
    public bool IsOf(LinkKey key) => Of(key.Axis).Key == key || key.Axis == FlowAxis.Site && Flow.Target?.Key == key.Name;

    /// <summary>Whether it was open at some time from `since` until `until`.</summary>
    public bool Within(ulong since, ulong until) => Flow.StartedMs < until && (Active || (Flow.EndedMs ?? Flow.StartedMs) >= since);

    /// <summary>What it is known to speak, or only what carries it.</summary>
    public string Protocol => (Flow.Sniff?.Protocol ?? Flow.Network.Name()).ToUpperInvariant();

    public string Rule => Flow.Rejection is { Params: { } args } && args.TryGetValue("rule_name", out var name) && name.GetString() is { Length: > 0 } text
        ? text : Flow.Rejection is { Reason: var why } ? Flows.Rule(why) is var rule && rule != why ? rule : "—" : Flows.Rule(Flow.Route.Reason);

    /// <summary>The groups it passed on the way out, the outer one first.</summary>
    public string Way => string.Join(" › ", [.. Flow.Route.Selectors.Select(s => Nodes.GroupLabel(s.Group)), Nodes.Label(Flow.Route.Outbound)]);

    public ulong? Length(ulong now) => TurnedAway || Tries.Count > 0 || Flow.StartedMs == 0 ? null : Math.Max(Flow.EndedMs ?? now, Flow.StartedMs) - Flow.StartedMs;

    public bool Matches(string query)
    {
        string q = query.Trim();
        return q.Length == 0 || new[] { Target, Flow.Destination, Source, Site, Rule, Exit, Protocol, Flow.Inbound, Flow.Source, Flow.Process, Flow.Route.Outbound, Id.ToString() }
            .Concat(Flow.Route.Selectors.SelectMany(s => new[] { s.Group, Nodes.GroupLabel(s.Group) })).Any(s => s?.Contains(q, StringComparison.OrdinalIgnoreCase) == true);
    }

    public static FlowRow Of(Flow f)
    {
        bool refused = f.State == FlowState.Rejected || f.Rejection is not null;
        bool ended = f.End is not null || f.State == FlowState.Closed;
        bool failed = f.Timing?.FailedStage is not null || f.End is { } e && Flows.Failed(e);
        var outcome = f.Rejection?.Code == ReasonCode.RouteQuicUnreachable ? FlowOutcome.FellBack : refused || f.End?.Code == ReasonCode.DnsBlocked ? FlowOutcome.Refused
            : !ended ? FlowOutcome.Active : failed ? FlowOutcome.Failed : FlowOutcome.Done;
        return new()
        {
            Flow = f, Names = FlowNames.Of(f, outcome), Outcome = outcome,
            Ending = refused ? f.Rejection is { } r ? Flows.Refusal(r) : null : f.End is { } end ? Flows.Ending(end) : null,
        };
    }

    public FlowRow Ended(FlowEnd e, ulong at) => Of(Flow with
    {
        State = FlowState.Closed, EndedMs = at, DownloadRate = 0, UploadRate = 0, DownloadedBytes = e.DownloadedBytes, UploadedBytes = e.UploadedBytes,
        App = e.App ?? Flow.App, Process = e.Process ?? Flow.Process, Domain = e.Domain ?? Flow.Domain, RegistrableDomain = e.RegistrableDomain ?? Flow.RegistrableDomain,
        Origin = e.Origin ?? Flow.Origin, Target = e.Target ?? Flow.Target, Timing = e.Timing ?? Flow.Timing, Transfer = e.Transfer ?? Flow.Transfer,
        Detail = e.Detail ?? Flow.Detail, Sniff = e.Sniff ?? Flow.Sniff, Route = e.Route,
        End = new() { Code = e.Code, Error = e.Error, Params = e.Params, Reason = e.Reason },
    });

    /// <summary>A second of traffic. A name or a timing read from the first data arrives once and stays.</summary>
    public FlowRow Moved(FlowTraffic t)
    {
        var flow = Flow with
        {
            DownloadRate = t.DownloadRate, UploadRate = t.UploadRate, DownloadedBytes = t.DownloadedBytes, UploadedBytes = t.UploadedBytes,
            App = t.App ?? Flow.App, Process = t.Process ?? Flow.Process, Domain = t.Domain ?? Flow.Domain, DomainSource = t.DomainSource ?? Flow.DomainSource,
            RegistrableDomain = t.RegistrableDomain ?? Flow.RegistrableDomain, Origin = t.Origin ?? Flow.Origin, Target = t.Target ?? Flow.Target,
            Timing = t.Timing ?? Flow.Timing, Sniff = t.Sniff ?? Flow.Sniff,
        };
        bool named = t.App is not null || t.Domain is not null || t.RegistrableDomain is not null || t.Origin is not null || t.Target is not null;
        return this with { Flow = flow, Names = named ? FlowNames.Of(flow, Outcome) : Names };
    }

    public FlowRow Idle() => RateNow == 0 ? this : this with { Flow = Flow with { DownloadRate = 0, UploadRate = 0 } };

    /// <summary>`[2001:db8::1]:443` and `192.0.2.1:443` apart; a bare host has no port.</summary>
    public static (string Host, string Port) Split(string address)
    {
        if (address.StartsWith('[') && address.IndexOf(']') is > 0 and var end) return (address[1..end], address[(end + 1)..].TrimStart(':'));
        int colon = address.LastIndexOf(':');
        return colon < 0 || address.IndexOf(':') != colon ? (address, "") : (address[..colon], address[(colon + 1)..]);
    }
}

/// <summary>The words of a connection's record.</summary>
public static partial class Flows
{
    /// <summary>What the kernel had the app do instead of QUIC: `改走 TCP`.</summary>
    public static string FellBack => Words.Text(TextTable.Action, ConclusionAction.RefuseQuic.Name());

    [GeneratedRegex(@"^rule (\d+)(?: \(([^)]*)\))?")]
    private static partial Regex Numbered { get; }

    /// <summary>`rule 4 (AI 服务), …` is that rule's name; `rule 4` its number; `final` the default.</summary>
    public static string Rule(string reason)
    {
        if (reason.StartsWith("inferred route.lan_direct ", StringComparison.Ordinal)) return L.Get("DirectLAN");
        if (reason.StartsWith("final", StringComparison.Ordinal)) return L.Get("Default");
        if (Numbered.Match(reason) is not { Success: true } m) return reason;
        return m.Groups[2].Length > 0 ? m.Groups[2].Value : $"{Words.Rule} {m.Groups[1].Value}";
    }

    /// <summary>Whether the reason has the name of the rule.</summary>
    public static bool Named(string reason) => Numbered.Match(reason) is { Success: true } m && m.Groups[2].Length > 0;

    /// <summary>The place among the rules, from 0, of the one a connection went by; null when it went by none.</summary>
    public static int? RuleIndex(string reason) => Numbered.Match(reason) is { Success: true } m ? int.Parse(m.Groups[1].Value, System.Globalization.CultureInfo.InvariantCulture) - 1 : null;

    public static string Origin(FlowOrigin o) => Origin(o.Kind, o.Key, o.Name);

    public static string Origin(FlowOriginKind kind, string key, string? name) => kind switch
    {
        FlowOriginKind.Rivulet => "Rivulet · " + Purpose(key),
        _ when !string.IsNullOrEmpty(name) => name,
        _ when key.Length == 0 => Unknown,
        FlowOriginKind.System when key == "unknown" => Unknown,
        FlowOriginKind.App or FlowOriginKind.System => key[(key.LastIndexOfAny(['/', '\\']) + 1)..],
        _ => key,
    };

    private static readonly string Unknown = L.Get("UnknownProcess");

    /// <summary>What the kernel's own connections were for.</summary>
    private static string Purpose(string key) => key.ToLowerInvariant() switch
    {
        "endpoints" => Words.Kind(ConclusionObjectKind.Endpoint),
        "icons" => L.Get("SiteIcon"),
        "subscriptions" => Words.Subscription,
        "rule_sets" => Words.RuleSet,
        "diagnostics" => L.Get("TestsAndDiagnostics"),
        "dns" => "DNS",
        "nodes" => L.Get("NodeConnection"),
        "other" => L.Get("Other"),
        _ => key,
    };

    /// <summary>
    /// Whether the far side or the way there failed. An app resetting its own connection is
    /// the app's business.
    /// </summary>
    public static bool Failed(FlowEndInfo e) =>
        e.Code is { } code ? code.Name() is var name && (name.StartsWith("outbound.", StringComparison.Ordinal) && code != ReasonCode.OutboundCancelled || code is ReasonCode.FlowFailed or ReasonCode.TailscalePeerOffline
            || code == ReasonCode.FlowRelayFailed && !(e.Params?.GetValueOrDefault("peer") is { ValueKind: System.Text.Json.JsonValueKind.String } peer && peer.GetString() == "app"))
        : e.Reason == FlowEndReason.Error && e.Error?.StartsWith("app ", StringComparison.OrdinalIgnoreCase) != true;

    public static string Ending(FlowEndInfo e)
    {
        if (e.Code is { } code && ReasonText.Phrase(code.Name(), e.Params) is { } phrase) return phrase;
        string? of = e.Reason switch
        {
            FlowEndReason.Completed => "flow.completed", FlowEndReason.IdleTimeout => "flow.idle_timeout", FlowEndReason.Closed => "flow.closed", FlowEndReason.Reload => "flow.reload",
            FlowEndReason.SelectorChanged => "flow.selector_changed", FlowEndReason.Shutdown => "flow.shutdown", _ => "flow.failed",
        };
        return Words.Reason(of);
    }

    /// <summary>Why it was refused; a rule's refusal says no more, the rule has a place of its own.</summary>
    public static string Refusal(FlowRefusal r)
    {
        string why = r.Code is { } code && code != ReasonCode.RouteRuleRejected && ReasonText.Phrase(code.Name(), r.Params) is { } phrase ? phrase : r.Cause switch
        {
            RejectCause.Rule => Words.Reason("route.rule_rejected"),
            RejectCause.FlowLimit => Words.Reason("route.flow_limit"),
            RejectCause.Block => Words.Reason("outbound.rejected"),
            RejectCause.Unsupported => Words.Reason("outbound.unsupported"),
            _ => r.Reason,
        };
        return r.Method == RejectMethod.Drop ? why + L.Get("Dropped") : why;
    }

    /// <summary>`850 ms`, `4.2 秒`, `2 分 28 秒`, `1 小时 5 分`.</summary>
    public static string Duration(ulong ms) => ms switch
    {
        < 1 => "<1 " + L.Get("Millisecond"),
        < 1000 => $"{ms} {L.Get("Millisecond")}",
        < 9950 => (ms / 1000.0).ToString("0.0", L.Current) + L.Get("SecondSuffix"),
        < 60_000 => L.F("Seconds", ms / 1000),
        < 3_600_000 => L.F("MinutesSeconds", ms / 60_000, ms / 1000 % 60),
        _ => L.F("HoursMinutes", ms / 3_600_000, ms / 60_000 % 60),
    };

    /// <summary>The site whose icon stands for a target; none for an address or an unnamed host.</summary>
    public static string? IconOf(string site) => Words.IsDomain(site) && !IPAddress.TryParse(site, out _) ? site : null;

    /// <summary>Where it lost most of its time, when it was slow: `慢在解析域名`.</summary>
    public static string? Slow(FlowRow row) =>
        row.Outcome != FlowOutcome.Failed && row.Flow.Timing?.SlowIn is { } leg && TextTable.Leg.GetValueOrDefault(leg.Name() + "/slow") is { } phrase
            ? TextTable.Fill(phrase, new Dictionary<string, string> { ["outbound"] = row.Exit, ["subject"] = row.Host })
            : null;

    /// <summary>The destination a search names, when it can be one: something to test.</summary>
    public static string? Host(string search)
    {
        string text = search.Trim().ToLowerInvariant();
        string name = text.Contains("://", StringComparison.Ordinal) ? Uri.TryCreate(text, UriKind.Absolute, out var uri) ? uri.Host : "" : text.Split('/')[0];
        string[] labels = name.Split('.');
        return labels.Length >= 2 && labels.All(l => l.Length > 0 && l.All(c => char.IsLetterOrDigit(c) || c == '-')) ? name : null;
    }

    // The inspector

    /// <summary>Each of its tries, or from when to when where they are many.</summary>
    private static string Tried(FlowRow row) => row.Tries.Count <= 8
        ? string.Join('\n', row.Tries.Select(t => $"{Format.Clock(t.AtMs)}  :{t.Port}")) : $"{Format.Clock(row.Tries[0].AtMs)} – {Format.Clock(row.Tries[^1].AtMs)}  {row.Times}";

    public sealed record Section(string Title, IReadOnlyList<(string Name, string Value)> Facts);

    /// <summary>What the rule is called that a connection went by.</summary>
    public static readonly string RuleFact = L.Get("MatchedRule");

    /// <summary>What the kernel recorded of a connection, in blocks; what it did not see is left out.</summary>
    /// <param name="rule">What its rule asked for then, where it has only a number.</param>
    public static IReadOnlyList<Section> Facts(FlowRow row, ulong now, Func<string, string?> network, bool direct = false, string? rule = null)
    {
        var f = row.Flow;
        var sections = new List<Section>();
        void Add(string title, params (string Name, string? Value)[] facts)
        {
            var known = facts.Where(x => !string.IsNullOrEmpty(x.Value)).Select(x => (x.Name, x.Value!)).ToList();
            if (known.Count > 0) sections.Add(new(title, known));
        }
        string? Ms(double? v) => v is { } ms ? Format.Ms(ms) : null;
        bool refused = row.TurnedAway;
        Add(L.Get("ThisConnection"),
            (L.Get("StartTime"), f.StartedMs > 0 ? Format.Clock(f.StartedMs) : null),
            (L.Get("DurationLabel"), row.Length(now) is { } length ? Duration(length) : null),
            (Words.Download, refused ? null : Format.Bytes(f.DownloadedBytes)),
            (Words.Upload, refused ? null : Format.Bytes(f.UploadedBytes)),
            (L.Get("Result"), row.Ending),
            (row.Outcome == FlowOutcome.FellBack ? FellBack : L.Get("Failed"), Tried(row)));
        Add(L.Get("Path"),
            (L.Get("Process"), f.Detail?.ProcessPath ?? f.Process), (L.Get("Inbound"), f.Inbound), (RuleFact, Words.Join(row.Rule, rule)), (L.Get("Outbound"), f.Route.Outbound.Length == 0 ? null : row.Way),
            (L.Get("Protocol"), Words.Join(f.Network.Name().ToUpperInvariant(), f.Sniff?.Protocol?.ToUpperInvariant())));
        var t = f.Timing;
        var wait = t?.Wait;
        // They follow one another and add up to the first byte.
        Add(L.Get("Elapsed"),
            (L.Get("FirstByte"), Ms(t?.FirstDownloadMs)), (L.Get("RuleMatching"), Ms(wait?.RoutingMs)), (ProblemWords.Leg(InsightLeg.Dns), Ms(wait?.DnsMs)), (ProblemWords.Leg(InsightLeg.Node), Ms(wait?.NodeMs)),
            (ProblemWords.Leg(InsightLeg.Site), wait?.SiteMs is { } site ? (t?.SiteEstimated == true && !direct ? "≈ " : "") + Format.Ms(site) : null),
            (ProblemWords.Leg(InsightLeg.Processing), Ms(wait?.ProcessingMs)), (L.Get("WaitingForApp"), Ms(wait?.AppMs)));
        Add(L.Get("NetworkAndAddresses"),
            (Words.Kind(ConclusionObjectKind.Network), f.NetworkId is { } id ? network(id) : null),
            (L.Get("SourceAddress"), f.Source), (L.Get("DestinationAddress"), f.Destination), (L.Get("ActualPeer"), f.Detail?.Remote == f.Destination ? null : f.Detail?.Remote));
        return sections;
    }
}
