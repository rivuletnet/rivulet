using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet.Tests;

/// <summary>An app that goes on trying QUIC does not fill the list with its tries.</summary>
public sealed class FallbackTests
{
    /// <summary>The cases that every client keeps to.</summary>
    [Fact]
    public void TriesOfOneAppForOneNameAreOneConnection()
    {
        var file = JsonNode.Parse(File.ReadAllText(Path.Combine(AppContext.BaseDirectory, "cases", "fallbacks.json")))!;
        var cases = file["cases"]!.AsArray();
        Assert.NotEmpty(cases);
        foreach (var item in cases)
        {
            var rows = item!["rows"]!.AsArray().Select(over =>
            {
                var flow = file["flow"]!.DeepClone().AsObject();
                foreach (var (name, value) in over!.AsObject())
                    if (value is null) flow.Remove(name);
                    else flow[name] = value.DeepClone();
                return FlowRow.Of(flow.Deserialize<Flow>(Wire.Options)!);
            }).ToList();
            var joined = FlowRow.Joined(rows);
            string Said(IEnumerable<(string App, IEnumerable<ulong> Ids)> shown) => $"{item["name"]}: " + string.Join(" | ", shown.Select(s => $"{s.App} {string.Join(',', s.Ids)}"));
            Assert.Equal(Said(item["shown"]!.AsArray().Select(s => (s!["app"]!.GetValue<string>(), s["rows"]!.AsArray().Select(r => r!.GetValue<ulong>())))),
                Said(joined.Select(r => (r.Names.Source.Key.Name, r.Tries.Count == 0 ? [r.Id] : r.Tries.Select(t => t.Id)))));
        }
    }

    /// <summary>One in the list and in the numbers around it, with all of its tries in its details.</summary>
    [Fact]
    public async Task TheListCountsThemOnce()
    {
        var model = new ConnectionsModel((await Sample.Open()).Store);
        var some = model.Listing;
        ulong now = Clock.Now;
        FlowRow Refused(ulong id, ulong at) => FlowRow.Of(new()
        {
            Id = id, Generation = 1, Inbound = "tun", Network = Network.Udp, Source = $"10.0.0.2:{50000 + id}", Destination = "192.0.2.1:443", Domain = "a.test", State = FlowState.Rejected,
            StartedMs = at, EndedMs = at, DownloadedBytes = 0, UploadedBytes = 0, DownloadRate = 0, UploadRate = 0, Origin = new() { Key = "browser", Kind = FlowOriginKind.App },
            Route = new() { Outbound = "node", Reason = "final" }, Rejection = new() { Cause = RejectCause.Observation, Code = ReasonCode.RouteQuicUnreachable, Method = RejectMethod.Default, Reason = "" },
        });
        List<FlowRow> rows = [Refused(1, now - 90_000), Refused(3, now - 89_700), Refused(4, now - 1_000)];
        model.Evidence = new("", rows, false);
        var run = Assert.Single(model.Listing.Rows);
        Assert.Equal((1, "×3", now - 90_000, now - 1_000), (model.Listing.Count(FlowScopeView.All), run.Times, run.Flow.StartedMs, run.Flow.EndedMs));
        Assert.Same(run, model.Find(run.Key));
        string tries = Flows.Facts(run, now, _ => null).SelectMany(s => s.Facts).Single(f => f.Name == "改走 TCP").Value;
        Assert.Equal([":50001", ":50003", ":50004"], tries.Split('\n').Select(t => t.Split("  ")[1]));
        // Another try leaves the row the one it was.
        model.Evidence = new("", [.. rows, Refused(5, now)], false);
        Assert.Equal(("×4", run.Key), (Assert.Single(model.Listing.Rows).Times, model.Listing.Rows[0].Key));
    }

    /// <summary>A counter that never gets through is one failure, however often its app tries.</summary>
    [Fact]
    public async Task FailuresAlikeAreCountedOnce()
    {
        var model = new ConnectionsModel((await Sample.Open()).Store);
        ulong now = Clock.Now;
        var rows = Enumerable.Range(1, 101).Select(i => FlowRow.Of(new()
        {
            Id = (ulong)i, Generation = 1, Inbound = "tun", Network = Network.Tcp, Source = $"10.0.0.2:{50000 + i}", Destination = "192.0.2.1:443", Domain = "a.test", State = FlowState.Closed,
            StartedMs = now - 200_000 + (ulong)i * 1000, EndedMs = now - 199_900 + (ulong)i * 1000, DownloadedBytes = 0, UploadedBytes = 0, DownloadRate = 0, UploadRate = 0,
            Origin = new() { Key = "browser", Kind = FlowOriginKind.App }, Route = new() { Outbound = "node", Reason = "final" }, Timing = new() { FailedStage = TimingStage.Confirm },
            End = new() { Code = ReasonCode.FlowRelayFailed, Reason = FlowEndReason.Error },
        })).ToList();
        model.Evidence = new("", rows, false);
        var one = Assert.Single(model.Listing.Rows);
        Assert.Equal((1, 1, "×101", (ulong?)null), (model.Listing.Count(FlowScopeView.Failed), model.Listing.Count(FlowScopeView.All), one.Times, one.Length(now)));
        Assert.EndsWith("×101", Flows.Facts(one, now, _ => null).SelectMany(s => s.Facts).Single(f => f.Name == "失败").Value);
    }
}
