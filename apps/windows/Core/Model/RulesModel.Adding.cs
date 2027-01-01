using System.Net;
using System.Text.RegularExpressions;
using Rivulet.Control;

namespace Rivulet;

/// <summary>What a new rule is about.</summary>
public enum RuleAbout
{
    Site, App, RuleSet, Protocol,
    /// <summary>Any conditions at all.</summary>
    Other,
}

/// <summary>An application there is on this computer.</summary>
/// <param name="Name">Its program's file name, which a rule goes by.</param>
/// <param name="Path">Where the program is, for its picture.</param>
public sealed record AppFound(string Title, string Name, string Path, bool Running);

/// <summary>Something to choose instead of typing it.</summary>
/// <param name="Value">What the condition says of it.</param>
/// <param name="Picture">What its picture is found by: a program's path, or the site.</param>
/// <param name="Known">Whether connections of it were seen, so that <paramref name="Taken"/> is known.</param>
/// <param name="Taken">The first rule they took; null for the default.</param>
public sealed record RuleChoice(string Title, string Value, string? Picture, bool Known = false, int? Taken = null)
{
    /// <summary>The value, when that is not the title.</summary>
    public string? Detail => Title == Value ? null : Value;
}

/// <summary>A kind of connection people ask for by name. What the kernel cannot tell a connection to be goes by its port, and says so.</summary>
public sealed record KnownProtocol(string Title, string Field, string Text)
{
    public string? Detail => Field == "port" ? L.Get("PortPrefix") + Text.Replace(", ", L.Get("ListSeparator"), StringComparison.Ordinal) : null;

    public static readonly IReadOnlyList<IReadOnlyList<KnownProtocol>> All =
    [
        [.. RuleText.Protocols.Select(p => new KnownProtocol(RuleText.Shown("protocol", p), "protocol", p))],
        [.. RuleText.Networks.Select(n => new KnownProtocol(n == "icmp" ? "ping" : RuleText.Shown("network", n), "network", n))],
        [new("SSH", "port", "22"), new(L.Get("RemoteDesktop"), "port", "3389"), new(L.Get("Mail"), "port", "25, 110, 143, 465, 587, 993, 995")],
    ];
}

/// <summary>A rule put together: what it is about, picked or typed, and where that goes.</summary>
public sealed class RuleAdding
{
    public RuleAbout About { get; internal set; }
    public string Typed { get; internal set; } = "";
    /// <summary>What was picked, while it stands as it was picked.</summary>
    public RuleChoice? Chosen { get; internal set; }
    public KnownProtocol? Protocol { get; internal set; }
    /// <summary>It goes before the rule that takes the connections now, wherever that is.</summary>
    public bool Follows { get; internal set; } = true;
    /// <summary>It joins the rules above that place and not the ones under it.</summary>
    public bool Under { get; internal set; }
    /// <summary>The place that changes nothing else, when it is known; past the end, after all rules.</summary>
    public int? Natural { get; internal set; }
    /// <summary>The sites and the apps connected lately, the latest first; null until they are read.</summary>
    public IReadOnlyList<RuleChoice>? Sites { get; internal set; }
    public IReadOnlyList<RuleChoice>? Apps { get; internal set; }
    /// <summary>The apps that run and the ones that are only installed, without those connected lately.</summary>
    public IReadOnlyList<RuleChoice> Running { get; internal set; } = [];
    public IReadOnlyList<RuleChoice> Installed { get; internal set; } = [];
}

public sealed partial class RulesModel
{
    private int _placing;
    private IReadOnlyList<AppFound> _found = [];

    /// <summary>Reads which applications run and are installed.</summary>
    public Func<Task<IReadOnlyList<AppFound>>> Programs { get; set; } = () => Task.FromResult<IReadOnlyList<AppFound>>([]);

    /// <summary>Opens an empty rule beside the list: at `at`, or before the rule it takes over from.</summary>
    public void Add(int? at = null, bool under = false) => Leave(() =>
    {
        var draft = new RuleDraft();
        draft.Rows.Clear();
        Start(draft, at);
        Editing!.Adding!.Follows = at is null;
        Editing.Adding.Under = under && at > 0;
        Suggest(Editing);
        Raise();
    });

    /// <summary>Opens one for what the search looked up, which only lacks where it goes.</summary>
    public void AddDestination()
    {
        if (Answer is not { } answer) return;
        Leave(() =>
        {
            string host = FlowRow.Split(answer.Destination).Host;
            var draft = new RuleDraft();
            (draft.Rows[0].Field, draft.Rows[0].Text) = IPAddress.TryParse(host, out _) ? ("ip_cidr", Single(host)) : ("domain", host);
            int at = answer.Waits ?? answer.Rule ?? Rules.Count;
            Start(draft, at);
            (Editing!.Adding!.About, Editing.Adding.Natural) = (RuleAbout.Other, at);
            Editing.Session.Touch();
            Raise();
        });
    }

    private void Start(RuleDraft draft, int? at)
    {
        Dismiss(false);
        draft.Outbound = Summary.Find(Final)?.Role == Role.Direct ? Outbounds.FirstOrDefault(o => o != Final) ?? Final : Outbounds.FirstOrDefault(o => Summary.Find(o)?.Role == Role.Direct) ?? Final;
        Begin(new() { At = Math.Min(at ?? Rules.Count, Rules.Count), Draft = draft, Original = draft.Copy(), Adding = new() });
    }

    private ConfigSummary Summary => store.Summary;

    private static string Single(string address) => address.Contains('/') ? address : address + (address.Contains(':') ? "/128" : "/32");

    private static bool IsAddress(string host) => IPAddress.TryParse(host.Split('/')[0], out _);

    [GeneratedRegex(@"^[\d.:a-f]+/\d+$")]
    private static partial Regex Range { get; }

    /// <summary>Hosts as they are pasted, addresses of pages included.</summary>
    internal static IReadOnlyList<string> Hosts(string text)
    {
        static string? Host(string part)
        {
            string t = part.ToLowerInvariant();
            if (t.IndexOf("://", StringComparison.Ordinal) is >= 0 and var scheme) t = t[(scheme + 3)..];
            if (Range.IsMatch(t)) return t;
            t = FlowRow.Split(t.Split('/')[0]).Host.Trim('.', '*');
            return t.Contains('.') || t.Contains(':') ? t : null;
        }
        return [.. text.Split([',', '，', '、', ' ', '\t', '\r', '\n'], StringSplitOptions.RemoveEmptyEntries).Select(Host).OfType<string>()];
    }

    private static IEnumerable<(string Field, string Text)> Rows(RuleAbout about, string text)
    {
        string trimmed = text.Trim();
        switch (about)
        {
            case RuleAbout.Site:
                var hosts = Hosts(text);
                if (hosts.Where(h => !IsAddress(h)).ToList() is { Count: > 0 } names) yield return ("domain_suffix", string.Join(", ", names));
                if (hosts.Where(IsAddress).Select(Single).ToList() is { Count: > 0 } addresses) yield return ("ip_cidr", string.Join(", ", addresses));
                break;
            case RuleAbout.App when trimmed.Length > 0: yield return ("process_name", trimmed); break;
            case RuleAbout.RuleSet when trimmed.Length > 0: yield return ("rule_set", trimmed); break;
        }
    }

    /// <summary>Takes what is typed for what the rule is about.</summary>
    public void Type(string text)
    {
        if (Editing is not { Adding: { } adding } e || Saving || adding.Typed == text) return;
        (adding.Typed, adding.Chosen, adding.Protocol) = (text, null, null);
        Describe(e, Rows(adding.About, text));
    }

    /// <summary>Takes something there is instead.</summary>
    public void Choose(RuleChoice choice)
    {
        if (Editing is not { Adding: { } adding } e || Saving) return;
        (adding.Typed, adding.Chosen) = (choice.Value, choice);
        Describe(e, [(adding.About == RuleAbout.Site ? "domain_suffix" : adding.About == RuleAbout.App ? "process_name" : "rule_set", choice.Value)]);
    }

    public void Choose(KnownProtocol known)
    {
        if (Editing is not { Adding: { } adding } e || Saving) return;
        (adding.Typed, adding.Protocol) = (known.Title, known);
        Describe(e, [(known.Field, known.Text)]);
    }

    public void Choose(RuleAbout about)
    {
        if (Editing is not { Adding: { } adding } e || Saving || adding.About == about) return;
        (adding.About, adding.Typed, adding.Chosen, adding.Protocol) = (about, "", null, null);
        // To the other conditions goes what there is already.
        Describe(e, about != RuleAbout.Other ? [] : e.Draft.Rows.Count == 0 ? [("domain_suffix", "")] : [.. e.Draft.Rows.Select(r => (r.Field, r.Text))]);
    }

    private void Describe(RuleEditing e, IEnumerable<(string Field, string Text)> rows)
    {
        e.Draft.Rows.Clear();
        e.Draft.Rows.AddRange(rows.Select(r => new RuleDraft.Row { Field = r.Field, Text = r.Text }));
        // A name and an address typed together: no connection is to both.
        e.Draft.Either = e.Draft.Rows.Count > 1;
        Place(e);
        Touch();
    }

    /// <summary>Where it goes to change nothing but what it is about: before the rule that has it now.</summary>
    private async void Place(RuleEditing e)
    {
        int asked = ++_placing;
        if (e.Adding is not { Follows: true } adding) return;
        Put(e, adding.Chosen is { Known: true } chosen ? chosen.Taken : null);
        if (adding.Chosen is { Known: true } || !Runs || e.Draft.Rows.FirstOrDefault() is not { Field: "domain_suffix" or "ip_cidr" } row || row.Values.Count == 0) return;
        string host = row.Values[0].Split('/')[0];
        // Typed letter by letter, it is asked for once.
        await Task.Delay(250);
        if (asked != _placing) return;
        RouteAnswer record;
        try
        {
            record = RouteAnswer.Of(await store.Connection.Call(Methods.RouteExplain, new Explain.Destination { DestinationValue = host.Contains(':') ? $"[{host}]:443" : $"{host}:443", Network = Network.Tcp }));
        }
        catch (Exception wrong) when (EditDesk.Expected(wrong))
        {
            return;
        }
        if (asked != _placing || !ReferenceEquals(Editing, e) || !adding.Follows) return;
        // One that goes by the address may have it too.
        Put(e, record.Waits ?? record.Rule);
        e.Session.Touch();
        Raise();
    }

    private void Put(RuleEditing e, int? before)
    {
        e.At = Math.Min(before ?? Rules.Count, Rules.Count);
        if (e.Adding is not { Follows: true } adding) return;
        (adding.Natural, adding.Under) = (e.At, false);
    }

    /// <summary>Puts it somewhere on purpose.</summary>
    public void PlaceAt(int at)
    {
        if (Editing is not { Adding: { } adding } e) return;
        (adding.Follows, adding.Under) = (false, false);
        e.At = Math.Clamp(at, 0, Rules.Count);
        Touch();
    }

    /// <summary>`第 4 条「cn sites」前面`, `最后`.</summary>
    public string PlaceText(int at) => at < Rules.Count ? L.F("BeforeRule", at + 1, RuleText.Title(Rules[at].Rule)) : L.Get("Last");

    /// <summary>The applications a condition can name: those connected lately, those that run, those installed; each once.</summary>
    public async Task<IReadOnlyList<(string Title, IReadOnlyList<RuleChoice> Choices)>> FindApps()
    {
        var seen = Seen(Runs && store.Status.IsOpen ? await ReadFlows() : []).Apps;
        await Survey();
        var (running, installed) = Apart(seen);
        return [(L.Get("RecentConnections"), Pictured(seen)), (L.Get("Running"), running), (L.Get("Installed"), installed)];
    }

    private async Task Survey()
    {
        if (_found.Count == 0) _found = await Programs();
    }

    private static bool Same(string a, string b) => string.Equals(a, b, StringComparison.OrdinalIgnoreCase);

    /// <summary>The ones seen by the name and the picture this computer has for them.</summary>
    private IReadOnlyList<RuleChoice> Pictured(IReadOnlyList<RuleChoice> seen) =>
        [.. seen.Select(s => _found.FirstOrDefault(f => Same(f.Name, s.Value)) is { } here ? s with { Title = here.Title, Picture = here.Path } : s)];

    private (IReadOnlyList<RuleChoice> Running, IReadOnlyList<RuleChoice> Installed) Apart(IReadOnlyList<RuleChoice> seen)
    {
        IReadOnlyList<RuleChoice> Of(bool running) => [.. _found.Where(f => f.Running == running && !seen.Any(s => Same(s.Value, f.Name))).Select(f => new RuleChoice(f.Title, f.Name, f.Path))];
        return (Of(true), Of(false));
    }

    /// <summary>The sites and apps connected lately, the latest first.</summary>
    private (IReadOnlyList<RuleChoice> Sites, IReadOnlyList<RuleChoice> Apps) Seen(IReadOnlyList<FlowRow> rows)
    {
        List<RuleChoice> Of(Func<FlowRow, (string Title, string Value, string? Picture)?> what, int most)
        {
            var found = new Dictionary<string, (RuleChoice Choice, int Order)>(StringComparer.OrdinalIgnoreCase);
            foreach (var row in rows)
            {
                if (what(row) is not var (title, value, picture)) continue;
                int? taken = Rules.FirstOrDefault(r => Took(row, r))?.Index;
                if (!found.TryGetValue(value, out var had)) found[value] = (new(title, value, picture, true, taken), found.Count);
                // The first of the rules that take them: before that one it takes them all.
                else if (taken is { } at && !(had.Choice.Taken < at)) found[value] = (had.Choice with { Taken = at }, had.Order);
            }
            return [.. found.Values.OrderBy(f => f.Order).Take(most).Select(f => f.Choice)];
        }
        static (string, string, string?)? Site(FlowRow row)
        {
            if (row.Flow.Domain is null || IsAddress(row.Host)) return null;
            string name = row.Flow.RegistrableDomain ?? row.Host;
            return (row.Flow.Target?.Site is { Name: { } title } site && site.Key == name ? title : name, name, name);
        }
        static (string, string, string?)? App(FlowRow row)
        {
            string? path = row.Flow.Process ?? row.Flow.Detail?.ProcessPath, name = path is { Length: > 0 } ? path[(path.LastIndexOfAny(['/', '\\']) + 1)..] : row.Flow.App;
            return string.IsNullOrEmpty(name) || row.Flow.Origin?.Kind == FlowOriginKind.Rivulet ? null : (row.Flow.Origin is { Name: { Length: > 0 } given } ? given : name, name, path);
        }
        return (Of(Site, 30), Of(App, 40));
    }

    private async void Suggest(RuleEditing e)
    {
        if (Runs && store.Status.IsOpen)
        {
            var (sites, apps) = Seen(await ReadFlows());
            if (!ReferenceEquals(Editing, e)) return;
            (e.Adding!.Sites, e.Adding.Apps) = (sites, apps);
            Raise();
        }
        await Survey();
        if (!ReferenceEquals(Editing, e)) return;
        var adding = e.Adding!;
        (adding.Running, adding.Installed) = Apart(adding.Apps ?? []);
        if (adding.Apps is { } seen) adding.Apps = Pictured(seen);
        Raise();
    }
}
