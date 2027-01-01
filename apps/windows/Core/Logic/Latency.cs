using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>How a latency result is coloured, with the thresholds every client uses.</summary>
public enum LatencyTone { None, Fast, Usable, Slow }

public static class Latency
{
    /// <summary>
    /// On the unified latency, one round trip. Most proxies sit a border or an ocean away,
    /// so 300 ms is still good; past 800 ms browsing feels it.
    /// </summary>
    public const ulong FastBelowMs = 300;
    public const ulong SlowFromMs = 800;

    public static LatencyTone Tone(LatencyResult? r) => r is null ? LatencyTone.None : Shown(r) switch
    {
        null => LatencyTone.Slow,
        < FastBelowMs => LatencyTone.Fast,
        < SlowFromMs => LatencyTone.Usable,
        _ => LatencyTone.Slow,
    };

    /// <summary>
    /// The unified latency (a second request on the same connection), or the new
    /// connection's when the second request did not succeed; null for a failed test.
    /// </summary>
    public static ulong? Shown(LatencyResult r) => r.Error is null ? r.UnifiedMs ?? r.ColdMs : null;

    /// <summary>The figure to sort by, in milliseconds; null for a failed test.</summary>
    public static double? Value(LatencyResult? r)
    {
        if (r is null || r.Error is not null) return null;
        return r.UnifiedMs is { } u ? r.UnifiedUs / 1000.0 ?? u : r.ColdUs / 1000.0 ?? r.ColdMs;
    }

    /// <summary>The figure without the unit: `8.4`, `42`, `&lt;1`.</summary>
    public static string? Figure(LatencyResult r) =>
        r.Error is not null ? null : r.UnifiedMs is { } u ? Format.MsFigure(r.UnifiedUs, u) : r.ColdMs is { } c ? Format.MsFigure(r.ColdUs, c) : null;

    /// <summary>`42 ms`, or the failure in a word or two.</summary>
    public static string Short(LatencyResult? r)
    {
        if (r is null) return "—";
        if (r.Error is not { } e) return Figure(r) is { } f ? f + " " + L.Get("Millisecond") : "—";
        // The stage that ran out of time, without the limit, to stay short.
        if (e.Code == ReasonCode.LatencyTimeout)
        {
            if (L.Language != "zh") return L.Get("Timeout");
            return (e.Params?.GetValueOrDefault("stage") is { ValueKind: JsonValueKind.String } s ? Words.Word("latency_stage", s.GetString()!) : "") + Words.Word("io_kind", "timed out");
        }
        return ReasonText.Of(e.Code, e.Params, Label(e.Kind));
    }

    private static string Label(LatencyErrorKind kind) => kind switch
    {
        LatencyErrorKind.Timeout => Words.Word("io_kind", "timed out"),
        LatencyErrorKind.Status => Words.Reason("latency.status/unknown"),
        LatencyErrorKind.Unknown => "—",
        _ => Words.Reason("latency." + kind.Name()),
    };

    /// <summary>The stages of the new connection that completed, in order.</summary>
    public static IReadOnlyList<(string Label, string Value)> Stages(LatencyResult r)
    {
        if (r.Segments is not { } s) return [];
        (string, ulong?, ulong?)[] all =
        [
            (Words.Word("latency_stage.resolve"), s.ResolveMs, s.ResolveUs), (Words.Word("latency_stage.connect"), s.ConnectMs, s.ConnectUs),
            (Words.Word("latency_stage.tls"), s.HandshakeMs, s.HandshakeUs), (Words.Word("latency_stage.http"), s.RequestMs, s.RequestUs),
        ];
        return [.. from x in all where x.Item2 is not null select (x.Item1, Format.MsFigure(x.Item3, x.Item2!.Value) + " " + L.Get("Millisecond"))];
    }
}
