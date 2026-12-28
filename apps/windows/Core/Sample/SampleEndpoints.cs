using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>The sample's network endpoints: a tailnet of ten devices and a tunnel with two peers.</summary>
internal static class SampleEndpoints
{
    private const string Tunnel = "wg";

    private static JsonObject Tailnet(JsonObject answers) => answers["tailscale.status"]![0]!.AsObject();
    private static JsonObject Waiting(string name) => new() { ["name"] = name, ["state"] = TailscaleState.NeedsLogin.Name(), ["peers"] = new JsonArray() };

    /// <summary>Tailscale endpoints that came with a change wait for their login; those it took out are gone.</summary>
    public static void Match(JsonObject answers, JsonNode config)
    {
        var names = (config["endpoints"]?.AsArray() ?? []).Where(e => FieldText.Text(e!["type"]) == EndpointKind.Tailscale).Select(e => FieldText.Text(e!["name"])).ToList();
        var there = answers["tailscale.status"]!.AsArray();
        // The first is the recorded one, which the rest of the sample speaks of.
        for (int i = there.Count - 1; i > 0; i--) if (!names.Contains(FieldText.Text(there[i]!["name"]))) there.RemoveAt(i);
        foreach (string name in names) if (!there.Any(t => FieldText.Text(t!["name"]) == name)) there.Add(Waiting(name));
    }

    /// <summary>The recording has the tunnel without its keys: here it has them, and runs.</summary>
    public static void Fill(JsonObject answers)
    {
        var peers = answers["config.get"]!["config"]!["endpoints"]!.AsArray().First(e => e!["name"]!.GetValue<string>() == Tunnel)!["peers"]!.AsArray();
        string Key(int i) => peers[i]!["public_key"]!.GetValue<string>();
        // A key that is no one's.
        byte[] key = [.. Enumerable.Range(1, 32).Select(i => (byte)(i * 7))];
        answers["device.get"]!["settings"]!["endpoints"]![Tunnel] = new JsonObject
        {
            ["private_key"] = Convert.ToBase64String(key), ["address"] = new JsonArray("10.8.0.2/32"), ["listen_port"] = 51820,
            ["peers"] = new JsonObject { [Key(0)] = new JsonObject { ["pre_shared_key"] = Convert.ToBase64String(key) } },
        };
        ulong now = Clock.Now;
        var components = answers["state.get"]!["components"]!.AsArray();
        components.RemoveAll(c => c!["name"]!.GetValue<string>() == Tunnel);
        components.Add(JsonSerializer.SerializeToNode(new ComponentStatus
        {
            Kind = "endpoint", Name = Tunnel, Status = "running", ListenPort = 51820,
            Peers =
            [
                new() { PublicKey = Key(0), Online = true, LastHandshakeMs = now - 98_000, RxBytes = 1_212_000_000, TxBytes = 94_500_000 },
                new() { PublicKey = Key(1), Online = false, LastHandshakeMs = now - 1_560_000, RxBytes = 27_800_000, TxBytes = 1_460_000 },
            ],
        }, Wire.Options));
        answers["stats.get"]!["outbounds"]!.AsArray().Add(JsonSerializer.SerializeToNode(
            new OutboundStats { Name = Tunnel, ActiveFlows = 4, DownloadedBytes = 1_240_000_000, UploadedBytes = 96_000_000 }, Wire.Options));
        Tailnet(answers)["home_relay_name"] = "Tokyo";
    }

    public static void Wait(JsonObject answers) =>
        answers["tailscale.status"] = new JsonArray(Waiting(FieldText.Text(Tailnet(answers)["name"])));

    public static JsonNode LogIn(JsonObject answers, string name)
    {
        var tailnet = answers["tailscale.status"]!.AsArray().FirstOrDefault(t => FieldText.Text(t!["name"]) == name) ?? throw new RpcException(ErrorCode.NotFound, $"no endpoint {name}");
        tailnet["login_url"] = "https://login.example.com/a/1f2e3d4c";
        return tailnet;
    }

    public static JsonNode SetExit(JsonObject answers, TailscaleSetExitNode request)
    {
        var tailnet = Tailnet(answers);
        var peers = tailnet["peers"]!.AsArray();
        string? node = request.Off == true ? null : request.Node ?? tailnet["configured_exit_node"]?.GetValue<string>();
        var used = peers.FirstOrDefault(p => node is not null && (p!["name"]!.GetValue<string>() == node || p["hostname"]!.GetValue<string>() == node));
        tailnet["exit_node_off"] = request.Off == true;
        tailnet["exit_node"] = used is null ? null : new JsonObject
        {
            ["allow_lan_access"] = true, ["chosen"] = request.Node is not null, ["peer"] = used["name"]!.DeepClone(), ["selector"] = node, ["usable"] = true,
        };
        foreach (var p in peers) if (p!["exit_node"]!.GetValue<bool>()) p["exit_node_in_use"] = ReferenceEquals(p, used);
        return tailnet;
    }

    /// <summary>Answers over the path the device has.</summary>
    public static JsonNode Ping(JsonObject answers, TailscalePing ping)
    {
        var peer = Tailnet(answers)["peers"]!.AsArray().First(p => p!["name"]!.GetValue<string>() == ping.Peer)!;
        if (peer["online"]?.GetValue<bool>() != true) throw new RpcException(ErrorCode.InvalidParams, $"no answer from {ping.Peer} within 5 s");
        var result = new JsonObject { ["peer"] = ping.Peer, ["ip"] = peer["addresses"]![0]!.DeepClone(), ["latency_ms"] = peer["latency_ms"]?.GetValue<double>() ?? 40 };
        if (peer["direct_address"] is { } direct) result["direct_address"] = direct.DeepClone(); else result["relay"] = peer["relay"]?.DeepClone();
        return result;
    }
}
