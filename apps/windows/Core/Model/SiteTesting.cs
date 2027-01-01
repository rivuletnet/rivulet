using Rivulet.Control;

namespace Rivulet;

/// <summary>What a test found: whether the target opens, what took the most, and the way it went with the time of each part.</summary>
/// <param name="Key">What was tested, as who asked calls it.</param>
/// <param name="Host">Where the test went.</param>
public sealed record SiteTest(string Key, string Host, bool Opens, string Said, InsightSiteOutbound? Way);

/// <summary>测一下: goes to a target the way a new connection would. One at a time, and only the last result.</summary>
public sealed class SiteTesting(KernelStore store)
{
    private int _round;

    /// <summary>One began, or is over.</summary>
    public event Action? Changed;

    /// <summary>What is being tested.</summary>
    public string? Testing { get; private set; }
    public SiteTest? Tested { get; private set; }

    /// <summary>The result of this one, when it was the last.</summary>
    public SiteTest? Of(string key) => Tested?.Key == key ? Tested : null;

    /// <summary>Takes back the result; one that still runs is no longer waited for.</summary>
    public void Forget()
    {
        _round++;
        (Testing, Tested) = (null, null);
    }

    public async Task Run(string key, string target)
    {
        if (Testing == key) return;
        int round = ++_round;
        string host = target.EndsWith(":443", StringComparison.Ordinal) ? target[..^4] : target;
        (Testing, Tested) = (key, null);
        Changed?.Invoke();
        SiteTest found;
        try
        {
            found = Found(key, host, await store.Connection.Call(Methods.DiagnoseRun, new DiagnoseRequest { Target = target }, TimeSpan.FromSeconds(60)));
        }
        catch (Exception e) when (EditDesk.Expected(e))
        {
            found = new(key, host, false, ReasonText.Of(e), null);
        }
        if (round != _round) return;
        (Testing, Tested) = (null, found);
        Changed?.Invoke();
    }

    private static SiteTest Found(string key, string host, Diagnosis d)
    {
        if (d.Route.Result?.Reject is not null) return new(key, host, false, Words.Blocked, null);
        if (d.Probe is { Failure: null, Result: { TcpConnected: true } probe })
        {
            string opens = Words.Word(probe.TlsHandshake ? "probe.opens" : "probe.connects");
            if (probe.Way?.Response.NowMs is { } ms) opens += " " + Format.Ms(ms);
            if (probe.Way?.Segments is { Count: > 1 } parts)
                opens += L.Get("Comma") + Words.Text(TextTable.Word, "probe.slowest", new Dictionary<string, string> { ["leg"] = ProblemWords.Leg(parts.MaxBy(p => p.NowMs ?? 0)!.Leg) });
            return new(key, host, true, opens, probe.Way);
        }
        // What the node looks up itself does not wait for this side's DNS.
        var failure = d.Probe.Failure ?? d.Route.Failure ?? d.Dns.Failure;
        string? why = failure?.Code is { } code ? ReasonText.Phrase(code.Name(), failure.Params) : null;
        return new(key, host, false, Words.Join(Words.Word("probe.fails"), why), null);
    }
}
