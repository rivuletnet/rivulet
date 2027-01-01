using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>The endpoint types with a page of their own: the one place the app names them.</summary>
public static class EndpointKind
{
    public const string Tailscale = "tailscale", WireGuard = "wireguard";

    /// <summary>What an address of a Tailscale control server of one's own looks like.</summary>
    public const string OwnServerExample = "https://headscale.example.com";

    public static bool HasPage(string type) => type is Tailscale or WireGuard;

    /// <summary>`ts`, then `ts-2`, `ts-3`… past the names taken.</summary>
    public static string Unique(string name, IReadOnlySet<string> taken)
    {
        string free = name;
        for (int i = 2; taken.Contains(free); i++) free = $"{name}-{i}";
        return free;
    }

    public static string BaseName(string type) => type switch { Tailscale => "ts", WireGuard => "wg", _ => type };

    /// <summary>A name from a file's: letters, digits, `-` and `_` kept.</summary>
    public static string? FromFile(string file) =>
        string.Concat(Path.GetFileNameWithoutExtension(file).Where(c => char.IsLetterOrDigit(c) || c is '-' or '_')) is { Length: > 0 } name ? name : null;
}

/// <summary>What the menu that adds an endpoint offers, in its order.</summary>
public enum EndpointAddition
{
    /// <summary>Written at once and on to the login: it needs nothing filled in.</summary>
    Tailscale,
    WireGuard,
    /// <summary>Another control server (Headscale), whose address is needed before the login.</summary>
    TailscaleOwnServer,
}

/// <summary>
/// An endpoint's parameters as one form edits them, taken apart again into the entry of the
/// configuration and this device's settings (`device.endpoints.<name>`), as the schema says
/// for the type. A WireGuard peer's pre-shared key is the device's, under the peer's key.
/// </summary>
public sealed class EndpointDraft
{
    public sealed class Peer(JsonObject value, string? preSharedKey = null)
    {
        public JsonObject Value { get; } = value;
        public string? PreSharedKey { get; set; } = preSharedKey;
        public string? PublicKey => FieldText.Text(Value["public_key"]) is { Length: > 0 } key ? key : null;
    }

    public string Type { get; }
    public string Name { get; set; }
    /// <summary>The configuration's fields but the name, the type and the peers.</summary>
    public JsonObject Shared { get; }
    /// <summary>This device's fields but the peers' keys.</summary>
    public JsonObject Device { get; }
    public List<Peer> Peers { get; } = [];
    public bool HasPeers => Type == EndpointKind.WireGuard;

    public EndpointDraft(string type, string name, JsonObject? entry = null, JsonObject? identity = null)
    {
        (Type, Name) = (type, name);
        Shared = entry?.DeepClone().AsObject() ?? [];
        Device = identity?.DeepClone().AsObject() ?? [];
        Shared.Remove("name");
        Shared.Remove("type");
        if (!HasPeers) return;
        Shared.Remove("peers", out var peers);
        Device.Remove("peers", out var keys);
        foreach (var p in peers as JsonArray ?? []) Peers.Add(new(p!.DeepClone().AsObject()));
        foreach (var p in Peers) p.PreSharedKey = p.PublicKey is { } key ? keys?[key]?["pre_shared_key"]?.GetValue<string>() : null;
    }

    /// <summary>The field's text while it is empty, where the schema's default is a value of the kernel's: port 0 takes a free one.</summary>
    public static string? Hint(string field) => field switch { "listen_port" => L.Get("Automatic"), "hostname" => L.Get("DeviceName"), _ => null };

    public JsonObject Entry
    {
        get
        {
            var o = Shared.DeepClone().AsObject();
            o["name"] = Name;
            o["type"] = Type;
            if (HasPeers) o["peers"] = new JsonArray([.. Peers.Select(p => p.Value.DeepClone())]);
            return o;
        }
    }

    public JsonObject Identity
    {
        get
        {
            var o = Device.DeepClone().AsObject();
            var keys = new JsonObject();
            foreach (var p in Peers) if (p is { PublicKey: { } key, PreSharedKey.Length: > 0 }) keys[key] = new JsonObject { ["pre_shared_key"] = p.PreSharedKey };
            if (keys.Count > 0) o["peers"] = keys;
            return o;
        }
    }

    /// <summary>The form's fields, those an ordinary user changes first; which are the device's is not the reader's business.</summary>
    /// <param name="ownServer">A new Tailscale endpoint on one's own control server starts with that.</param>
    public static (IReadOnlyList<Catalog.Field> Primary, IReadOnlyList<Catalog.Field> More) Layout(string type, Catalog catalog, bool ownServer = false)
    {
        string[] first = type switch
        {
            EndpointKind.Tailscale when ownServer => ["control_url", "auth_key"],
            EndpointKind.Tailscale => ["hostname", "accept_routes"],
            EndpointKind.WireGuard => ["private_key", "address"],
            _ => [],
        };
        // Of the rest, those with a purpose of their own before the technical ones.
        string[] next = ["hostname", "accept_routes", "exit_node", "advertise_exit_node", "advertise_routes", "control_url", "auth_key", "listen_port"];
        // The peers have a part of their own, and `workers` does nothing.
        var device = catalog.DeviceFieldsOf(type);
        var all = device.Concat((catalog.Spec(type)?.Fields ?? []).Where(f => device.All(d => d.Name != f.Name))).Where(f => f.Name is not ("peers" or "workers")).ToList();
        var primary = first.Select(n => all.Find(f => f.Name == n)).OfType<Catalog.Field>().ToList();
        return (primary, [.. all.Except(primary).OrderBy(f => Array.IndexOf(next, f.Name) is >= 0 and var i ? i : next.Length)]);
    }

    /// <summary>What keeps the draft from being saved, in words.</summary>
    public string? Problem(IReadOnlySet<string> taken, bool isNew)
    {
        string name = Name.Trim();
        if (name.Length == 0) return L.Get("NameIsMissing");
        if (isNew && taken.Contains(name)) return L.F("AlreadyExists", name);
        if (!HasPeers) return null;
        if (Peers.Count == 0) return L.Get("NoPeers");
        for (int i = 0; i < Peers.Count; i++)
        {
            if (Peers[i].PublicKey is null) return L.F("PeerNeedsAPublicKey", i + 1);
            if (FieldText.Empty(Peers[i].Value["allowed_ips"])) return L.F("PeerNeedsAllowedIPs", i + 1);
        }
        return null;
    }
}

public enum PeerScope { All, Online, Direct, Relay, Offline }

/// <summary>The peers a search leaves, how many each scope has of them, and those of the scope chosen.</summary>
public sealed class PeerDirectory<T>
{
    public IReadOnlyDictionary<PeerScope, int> Counts { get; }
    public IReadOnlyList<T> Rows { get; }

    public PeerDirectory(IEnumerable<T> peers, PeerScope scope, Func<T, bool?> online, Func<T, TailscalePath?>? path = null)
    {
        var all = peers.ToList();
        bool In(T p, PeerScope s) => s switch
        {
            // An unknown state is no proof of a lost connection.
            PeerScope.All => true,
            PeerScope.Offline => online(p) == false,
            PeerScope.Online => online(p) == true,
            _ => online(p) == true && path?.Invoke(p) == (s == PeerScope.Direct ? TailscalePath.Direct : TailscalePath.Relay),
        };
        Counts = Enum.GetValues<PeerScope>().ToDictionary(s => s, s => all.Count(p => In(p, s)));
        Rows = [.. all.Where(p => In(p, scope))];
    }
}

/// <summary>Tailscale's devices and states in words.</summary>
public static class TailnetText
{
    public static string Scope(PeerScope scope) => scope switch
    {
        PeerScope.All => L.Get("All"), PeerScope.Online => L.Get("Online"), PeerScope.Direct => Words.Direct, PeerScope.Relay => L.Get("Relay"), _ => L.Get("Offline"),
    };

    public static string State(TailscaleState state) => Words.Word("tailscale_state", state.Name());

    /// <summary>`macbook` of `macbook.example.ts.net`; a device shared from another tailnet keeps its whole name.</summary>
    public static string Short(string name, string? suffix) => suffix is { Length: > 0 } && name.EndsWith("." + suffix, StringComparison.Ordinal) ? name[..^(suffix.Length + 1)] : name;

    private static readonly Dictionary<string, string> Systems = new()
    {
        ["macos"] = "macOS", ["darwin"] = "macOS", ["ios"] = "iOS", ["ipados"] = "iPadOS", ["android"] = "Android", ["windows"] = "Windows",
        ["linux"] = "Linux", ["freebsd"] = "FreeBSD", ["openbsd"] = "OpenBSD", ["tvos"] = "tvOS",
    };

    /// <summary>`macOS 15.2`.</summary>
    public static string System(TailscalePeer p) =>
        $"{Systems.GetValueOrDefault(p.Os.ToLowerInvariant()) ?? (p.Os.Length > 0 ? p.Os : "—")} {p.OsVersion}".TrimEnd();

    /// <summary>`3 小时前在线`, or `离线`.</summary>
    public static string LastOnline(TailscalePeer p, ulong now) => p.LastSeenMs is { } seen ? L.F("OnlineAt", Format.Ago(seen, now)) : L.Get("Offline");

    /// <summary>How a device is reached now.</summary>
    public static string Path(TailscalePeer p) => p.Online switch
    {
        null => L.Get("UnknownStatus"),
        false => L.Get("Offline"),
        _ => p.Path switch
        {
            TailscalePath.Direct => Words.Direct,
            TailscalePath.Relay => (p.RelayName ?? p.Relay) is { } relay ? L.Get("RelayPrefix") + relay : L.Get("Relay"),
            TailscalePath.Idle => L.Get("Idle"),
            _ => p.Path.Name(),
        },
    };

    public static string? Subnets(TailscalePeer p) => p.Subnets.Count == 0 ? null : string.Join(L.Get("ListSeparator"), p.Subnets) + (p.SubnetsAccepted ? "" : L.Get("NotAcceptedLocally"));

    /// <summary>`1.78.1` of `1.78.1-t0123abcd`.</summary>
    public static string Version(string version) => version.Split('-')[0];

    /// <summary>Whether a name is this device's: its whole name, its host name, either without the tailnet, or an address.</summary>
    public static bool Named(TailscalePeer p, string name) =>
        p.Name == name || p.Hostname == name || p.Name.Split('.')[0] == name || p.Hostname.Split('.')[0] == name || p.Addresses.Contains(name);

    public static bool Matches(TailscalePeer p, string query) =>
        query.Length == 0 || new[] { p.Name, p.Hostname, System(p) }.Concat(p.Addresses).Concat(p.Tags).Any(t => t.Contains(query, StringComparison.OrdinalIgnoreCase));

    /// <summary>What there is to know about this device on the tailnet.</summary>
    public static IReadOnlyList<(string Name, string Value)> Facts(TailscaleStatus s)
    {
        var o = new List<(string, string)>();
        void Add(string name, string? value)
        {
            if (value is { Length: > 0 }) o.Add((name, value));
        }
        foreach (string address in s.Node?.Addresses ?? []) Add(address.Contains(':') ? "IPv6" : "IPv4", address);
        Add("MagicDNS", s.MagicDnsSuffix);
        if (s.Taildrop is { } files)
            Add("Taildrop", !files.Enabled ? L.Get("TaildropDisabled") : files.ToDirectory ? "taildrop_directory"
                : files.Waiting > 0 ? L.F("TaildropWaiting", files.Waiting) : L.Get("TaildropReady"));
        if (s is { ExitNode: { } exit, ExitNodeOff: not true }) Add(L.Get("LocalNetwork"), exit.AllowLanAccess ? Words.Direct : L.Get("ViaExitNode"));
        if (s.PortMapping is { } m)
            Add(L.Get("PortMapping"), m.Protocol is { } p ? Words.Join(p switch { "nat-pmp" => "NAT-PMP", "pcp" => "PCP", "upnp" => "UPnP", _ => p }, m.ExternalAddress) : L.Get("Absent"));
        Add(L.Get("PrimaryRelay"), s.HomeRelayName ?? s.HomeRelay);
        Add(L.Get("Account"), s.Node?.User);
        Add(L.Get("KeyExpires"), s.Node?.KeyExpiryMs is { } expiry ? Format.Date(expiry) : null);
        Add(L.Get("AfterWake"), s.WakeRelay is { } wake ? ReasonText.Of(wake) : null);
        return o;
    }

    public static string? Error(TailscaleStatus s) => s.Error is null ? null : ReasonText.Of(s.Code, s.Params, s.Error);
}

/// <summary>The exit node of a tailnet: which there are, which is used, and which this device's settings name.</summary>
public static class ExitNodes
{
    public static IReadOnlyList<TailscalePeer> Options(TailscaleStatus s) => [.. s.Peers.Where(p => p.ExitNode).OrderBy(p => p.Name, StringComparer.CurrentCultureIgnoreCase)];

    /// <summary>The name of the one in use; null for none.</summary>
    public static string? Current(TailscaleStatus s) => s is { ExitNodeOff: not true, ExitNode: { } exit } ? TailnetText.Short(exit.Peer ?? exit.Selector, s.MagicDnsSuffix) : null;

    public static TailscalePeer? CurrentPeer(TailscaleStatus s) =>
        s is { ExitNodeOff: not true, ExitNode: { } exit } ? s.Peers.FirstOrDefault(p => p.Name == exit.Peer || TailnetText.Named(p, exit.Selector)) : null;

    /// <summary>The name of the one in this device's settings when another was chosen in the app: what going back brings.</summary>
    public static string? Restorable(TailscaleStatus s) =>
        s.ConfiguredExitNode is { } configured && (s.ExitNodeOff == true || s.ExitNode?.Chosen == true) ? TailnetText.Short(configured, s.MagicDnsSuffix) : null;

    /// <summary>
    /// The request for a device, or none. The one in this device's settings, or none where they
    /// name none, drops the app's choice, so that the settings apply again.
    /// </summary>
    public static TailscaleSetExitNode Choose(TailscalePeer? peer, TailscaleStatus s) => peer switch
    {
        null => new() { Name = s.Name, Off = s.ConfiguredExitNode is not null ? true : null },
        _ when s.ConfiguredExitNode is { } c && TailnetText.Named(peer, c) => new() { Name = s.Name },
        _ => new() { Name = s.Name, Node = peer.Name },
    };
}

/// <summary>A WireGuard endpoint as its page shows it: the configuration's peers, this device's settings and what the kernel reports.</summary>
public sealed record WireGuardView
{
    public sealed record Peer(string PublicKey, string? Endpoint, IReadOnlyList<string> Allowed, long? Keepalive, string? Reserved, bool PreShared, EndpointPeer? Live)
    {
        /// <summary>Whether it shook hands within a session's life; null while the endpoint does not run.</summary>
        public bool? Online => Live?.Online;
        public string Title => Endpoint ?? WireGuardKey.Short(PublicKey);
        public string Address => Endpoint ?? L.Get("WaitingForPeer");
        /// <summary>`38 秒前握手`; null before the first.</summary>
        public string? Handshake(ulong now) => Live?.LastHandshakeMs is { } at ? L.F("HandshakeTime", Format.Ago(at, now)) : null;
    }

    private static readonly string[] Required = ["private_key", "address"];

    public string Name { get; }
    /// <summary>`running`, `stopped`, `draining`, `unavailable`, or an error; null when the kernel does not have it.</summary>
    public string? State { get; }
    /// <summary>What the endpoint needs from this device and lacks.</summary>
    public IReadOnlyList<string> Missing { get; }
    public IReadOnlyList<string> Addresses { get; }
    public int? Port { get; }
    public IReadOnlyList<Peer> Peers { get; }
    public OutboundStats? Traffic { get; }

    public WireGuardView(Component component, JsonElement? device, RuntimeState? runtime, Stats? stats)
    {
        Name = component.Name;
        var reported = runtime?.Components.FirstOrDefault(c => c.Kind == "endpoint" && c.Name == Name);
        State = reported?.Status;
        var identity = DeviceShape.Identity(device, Name);
        Missing = [.. Required.Where(f => FieldText.Empty(identity[f]))];
        Addresses = [.. (identity["address"] as JsonArray ?? []).Select(FieldText.Text)];
        Port = reported?.ListenPort is { } bound ? bound : int.TryParse(FieldText.Text(identity["listen_port"]), out int port) && port > 0 ? port : null;
        // Left out while it carried nothing.
        Traffic = stats is null ? null : stats.Outbounds.FirstOrDefault(o => o.Name == Name)
            ?? new() { Name = Name, ActiveFlows = 0, DownloadedBytes = 0, UploadedBytes = 0 };
        Peers = [.. DeviceShape.List(component.Value, "peers").Where(p => DeviceShape.Text(p, "public_key") is not null).Select(p =>
        {
            string key = DeviceShape.Text(p, "public_key")!;
            string? host = DeviceShape.Text(p, "address"), at = DeviceShape.Get(p, "port")?.GetRawText();
            if (host is not null && at is not null) host = (host.Contains(':') ? $"[{host}]" : host) + ":" + at;
            var interval = DeviceShape.Text(p, "persistent_keepalive_interval") ?? "";
            var digits = interval.AsSpan().TrimEnd("mshd".AsSpan());
            long keepalive = long.TryParse(digits, out var amount) ? interval[digits.Length..] switch
            {
                "ms" => amount / 1000, "s" => amount, "m" => amount * 60,
                "h" => amount * 3600, "d" => amount * 86400, _ => 0
            } : 0;
            return new Peer(key, host, [.. DeviceShape.List(p, "allowed_ips").Select(RuleText.Plain)], keepalive > 0 ? keepalive : null,
                DeviceShape.Get(p, "reserved") is { } r ? FieldText.Of(r) : null, !FieldText.Empty(identity["peers"]?[key]?["pre_shared_key"]),
                reported?.Peers?.FirstOrDefault(x => x.PublicKey == key));
        })];
    }

    public bool Works => Missing.Count == 0 && State != "unavailable";
    public bool Running => Works && State == "running";
    public string? Error => Works && State is not (null or "running" or "stopped" or "draining") ? State : null;

    public string Status => !Works ? Words.Reason("config.device_identity_missing") : State switch
    {
        "running" => Words.Word("tailscale_state.running"), "stopped" => L.Get("Stopped"), "draining" => L.Get("Stopping"), null => L.Get("NotStarted"), _ => L.Get("ErrorStatus"),
    };

    public PeerDirectory<Peer> Directory(string search, PeerScope scope)
    {
        string q = search.Trim();
        return new(Peers.Where(p => q.Length == 0 || p.PublicKey.Contains(q, StringComparison.Ordinal) || p.Allowed.Append(p.Endpoint ?? "").Any(t => t.Contains(q, StringComparison.OrdinalIgnoreCase))),
            scope, p => p.Online);
    }
}
