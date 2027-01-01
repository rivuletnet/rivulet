using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// How `capture.get` shows: the system proxy and TUN, each asked for or not and whether the
/// system agrees, with a short tag saying how it does not.
/// </summary>
public sealed record CaptureLook
{
    public readonly record struct Way(bool On, bool Matches);

    public Way SystemProxy { get; }
    public Way Tun { get; }
    /// <summary>What the system has instead: `外部修改`, `路由缺失`.</summary>
    public string? Tag { get; }
    /// <summary>The kernel's reason in words.</summary>
    public string? Reason { get; }

    public bool Matches => SystemProxy.Matches && Tun.Matches;

    public CaptureLook(CaptureStatus s, bool external = false)
    {
        SystemProxy = new(s.Desired.SystemProxy, s.Actual.SystemProxy == s.Desired.SystemProxy);
        Tun = new(s.Desired.Tun, s.Actual.Tun == s.Desired.Tun);
        if (Matches) return;
        if (s.Code is not null || s.Reason is not null) Reason = ReasonText.Of(s.Code, s.Params, s.Reason ?? "");
        Tag = Differs(s, external);
    }

    /// <summary>TUN first, as the kernel reports them.</summary>
    private static string Differs(CaptureStatus s, bool external)
    {
        string changed = Words.Reason("capture.external_change");
        if (s.Actual.Tun != s.Desired.Tun)
        {
            if (s.Actual.Tun is null) return L.Get("CouldNotRead");
            if (!s.Desired.Tun) return L.Get("TUNStillActive");
            if (s.Tun is not { } tun) return L.Get("TUNIsOff");
            if (tun.InterfacePresent == false) return L.Get("AdapterMissing");
            return tun.RoutesMissing is { Count: > 0 } ? L.Get("RoutesMissing") : external ? changed : L.Get("Mismatch");
        }
        if (s.Actual.SystemProxy is null) return L.Get("CouldNotRead");
        if (!s.Desired.SystemProxy) return L.Get("ProxyStillActive");
        return external || s.SystemProxy is { Owned: false } ? changed : L.Get("Inactive");
    }

    /// <summary>The ways that are on: `系统代理和 TUN`, or `关`.</summary>
    public static string Label(bool systemProxy, bool tun) => (systemProxy, tun) switch
    {
        (true, true) => L.F("Both", Words.SystemProxy, Words.Tun),
        (true, false) => Words.SystemProxy,
        (false, true) => Words.Tun,
        _ => Words.Word("switch.off"),
    };

    public static string? Label(CaptureActual a) => a is { SystemProxy: { } proxy, Tun: { } tun } ? Label(proxy, tun) : null;

    /// <summary>The home page's subtitle.</summary>
    public string Status(bool busy)
    {
        if (busy) return L.Get("SwitchingCaptureMethod");
        if (!Matches) return L.Get("CaptureStateMismatch");
        if (!SystemProxy.On && !Tun.On) return L.Get("SystemTrafficIsNotCaptured");
        return Label(SystemProxy.On, Tun.On) + (Tun.On ? L.Get("ActiveSuffix") : L.Get("Capturing"));
    }
}

/// <summary>The device settings (`device.jsonc`) and the `device.set` changes the app sends: each replaces one top-level item.</summary>
public static class DeviceShape
{
    /// <summary>The port a newly turned-on local proxy listens on.</summary>
    public const int ProxyPort = 7488;

    public static JsonElement? Get(JsonElement? json, string key) =>
        json is { ValueKind: JsonValueKind.Object } o && o.TryGetProperty(key, out var v) && v.ValueKind != JsonValueKind.Null ? v : null;
    public static string? Text(JsonElement? json, string key) => Get(json, key) is { ValueKind: JsonValueKind.String } v ? v.GetString() : null;
    public static IEnumerable<JsonElement> List(JsonElement? json, string key) =>
        Get(json, key) is { ValueKind: JsonValueKind.Array } v ? v.EnumerateArray() : [];

    /// <summary>The inbounds the system proxy can point at: the local proxy and declared mixed and HTTP inbounds.</summary>
    public static IReadOnlyList<string> ProxyInbounds(JsonElement device)
    {
        var o = new List<string>();
        if (ProxyPortOf(device) is not null) o.Add(ProxyName(device));
        o.AddRange(from i in List(device, "inbounds") where Text(i, "type") is "mixed" or "http" let name = Text(i, "name") where name is not null select name);
        return o;
    }

    public static string ProxyName(JsonElement device) => Text(Get(device, "proxy"), "name") ?? "proxy";
    private static bool Enabled(JsonElement listener) => Get(listener, "enabled") is not { ValueKind: JsonValueKind.False };

    /// <summary>The local proxy's port when listening.</summary>
    public static int? ProxyPortOf(JsonElement device) =>
        Get(device, "proxy") is { } proxy && Enabled(proxy) && Get(proxy, "port") is { ValueKind: JsonValueKind.Number } p ? p.GetInt32() : null;

    private static void Toggle(Dictionary<string, object?> listener, bool on)
    {
        if (on) listener.Remove("enabled"); else listener["enabled"] = false;
    }

    public static Dictionary<string, JsonElement> ToggleProxy(bool? on, JsonElement device, int? port = null)
    {
        var proxy = Fields(Get(device, "proxy"));
        proxy.TryAdd("port", ProxyPort);
        if (port.HasValue) proxy["port"] = port.Value;
        if (on.HasValue) Toggle(proxy, on.Value);
        return new() { ["proxy"] = Wire.Write(proxy) };
    }

    /// <summary>What an endpoint is set to on this device.</summary>
    public static JsonObject Identity(JsonElement? device, string name) => FieldText.Object(Get(Get(device, "endpoints"), name));

    /// <summary>Replaces an endpoint's settings on this device, or clears them when there are none.</summary>
    public static JsonElement SetIdentity(string name, JsonObject value) =>
        Wire.Write(new JsonObject { ["endpoints"] = new JsonObject { [name] = value.Count == 0 ? null : value.DeepClone() } });

    // The remote panel

    /// <summary>The port a newly turned-on panel listens on.</summary>
    public const int PanelPort = 7489;
    /// <summary>The panel's address for this machine only, and for the local network.</summary>
    public const string Loopback = "127.0.0.1", AnyAddress = "0.0.0.0";
    /// <summary>What an account may do, in the schema's order.</summary>
    public static readonly IReadOnlyList<(string Level, string Title)> AccountLevels =
        [("read_only", L.Get("ReadOnly")), ("test_traffic", L.Get("Test")), ("modify_state", L.Get("Edit")), ("destructive", L.Get("FullControl"))];

    public sealed record PanelAddress(string Listen, int Port)
    {
        public bool IsLocal => Listen is Loopback or "::1" or "localhost";
    }

    public sealed record PanelAccount(string Name, string Level);

    /// <summary>Where the panel listens; null when it is off.</summary>
    public static PanelAddress? Panel(JsonElement device) =>
        Get(Get(device, "control"), "http") is { } http && Enabled(http) && Get(http, "listen_port") is { ValueKind: JsonValueKind.Number } port ? new(Text(http, "listen") ?? Loopback, port.GetInt32()) : null;

    public static IReadOnlyList<PanelAccount> Accounts(JsonElement device) =>
        [.. List(Get(device, "control"), "accounts").Select(a => new PanelAccount(Text(a, "username") ?? "", Text(a, "level") ?? AccountLevels[0].Level))];

    /// <summary>A name the panel takes: 1 to 64 ASCII letters, digits and `._-@`.</summary>
    public static bool ValidUser(string name) => name.Length is >= 1 and <= 64 && name.All(c => char.IsAsciiLetterOrDigit(c) || "._-@".Contains(c));

    public static Dictionary<string, JsonElement> TogglePanel(bool? on, JsonElement device, int? port = null, string? listen = null) => Control(device, control =>
    {
        var http = Fields(Get(Get(device, "control"), "http"));
        if (http.Count == 0)
        {
            http["listen"] = Loopback;
            http["listen_port"] = PanelPort;
        }
        if (listen != null) http["listen"] = listen;
        if (port.HasValue) http["listen_port"] = port.Value;
        if (on.HasValue) Toggle(http, on.Value);
        control["http"] = http;
    });

    /// <summary>Adds an account with a password hash of `rivulet passwd`.</summary>
    public static Dictionary<string, JsonElement> AddAccount(string name, string hash, string level, JsonElement device) =>
        Accounts(device, list => list.Add(new() { ["username"] = name, ["password_hash"] = hash, ["level"] = level }));
    public static Dictionary<string, JsonElement> RemoveAccount(string name, JsonElement device) =>
        Accounts(device, list => list.RemoveAll(a => Named(a, name)));
    public static Dictionary<string, JsonElement> SetLevel(string name, string level, JsonElement device) => Accounts(device, list =>
    {
        foreach (var account in list.Where(a => Named(a, name))) account["level"] = level;
    });

    private static bool Named(Dictionary<string, object?> account, string name) => account.GetValueOrDefault("username") is JsonElement e && e.GetString() == name;

    private static Dictionary<string, JsonElement> Accounts(JsonElement device, Action<List<Dictionary<string, object?>>> edit) => Control(device, control =>
    {
        var list = List(Get(device, "control"), "accounts").Select(a => Fields(a)).ToList();
        edit(list);
        if (list.Count > 0) control["accounts"] = list; else control.Remove("accounts");
    });

    private static Dictionary<string, JsonElement> Control(JsonElement device, Action<Dictionary<string, object?>> edit)
    {
        var control = Fields(Get(device, "control"));
        edit(control);
        return new() { ["control"] = control.Count == 0 ? Wire.Write<object?>(null) : Wire.Write(control) };
    }

    private static Dictionary<string, object?> Fields(JsonElement? json) =>
        json is { ValueKind: JsonValueKind.Object } o ? o.EnumerateObject().ToDictionary(p => p.Name, p => (object?)p.Value) : [];
}
