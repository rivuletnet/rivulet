using System.Numerics;
using System.Security.Cryptography;
using System.Text.Json.Nodes;

namespace Rivulet;

/// <summary>WireGuard's keys: Curve25519, in base64.</summary>
public static class WireGuardKey
{
    private static readonly BigInteger P = BigInteger.Pow(2, 255) - 19;

    /// <summary>A new private key, as `wg genkey` makes.</summary>
    public static string Generate()
    {
        byte[] key = RandomNumberGenerator.GetBytes(32);
        Clamp(key);
        return Convert.ToBase64String(key);
    }

    /// <summary>The public key of a private one, as `wg pubkey` gives; null when it is not one.</summary>
    public static string? Public(string? privateKey)
    {
        byte[] k = new byte[33];
        if (privateKey is null || !Convert.TryFromBase64String(privateKey.Trim(), k, out int length) || length != 32) return null;
        k = k[..32];
        Clamp(k);
        // RFC 7748, section 5. The platform has no X25519 of its own; this runs once for a
        // key the user is looking at, so it does not try to take the same time for every key.
        BigInteger x1 = 9, x2 = 1, z2 = 0, x3 = 9, z3 = 1;
        for (int t = 254; t >= 0; t--)
        {
            bool bit = (k[t / 8] >> (t % 8) & 1) == 1;
            if (bit) (x2, z2, x3, z3) = (x3, z3, x2, z2);
            BigInteger a = x2 + z2, b = x2 - z2, da = (x3 - z3) * a, cb = (x3 + z3) * b, aa = a * a % P, bb = b * b % P, e = aa - bb;
            (x3, z3) = (Mod((da + cb) * (da + cb)), Mod(x1 * Mod((da - cb) * (da - cb))));
            (x2, z2) = (Mod(aa * bb), Mod(e * (aa + 121665 * e)));
            if (bit) (x2, z2, x3, z3) = (x3, z3, x2, z2);
        }
        byte[] u = Mod(x2 * BigInteger.ModPow(z2, P - 2, P)).ToByteArray(isUnsigned: true);
        Array.Resize(ref u, 32);
        return Convert.ToBase64String(u);
    }

    private static BigInteger Mod(BigInteger v) => (v % P + P) % P;

    private static void Clamp(byte[] k)
    {
        k[0] &= 248;
        k[31] = (byte)(k[31] & 127 | 64);
    }

    /// <summary>`cGVl…MDA=`: a key's start and end, enough to tell keys apart.</summary>
    public static string Short(string key) => key.Length <= 12 ? key : $"{key[..4]}…{key[^4..]}";
}

/// <summary>
/// A wg-quick file read into an endpoint: this device's keys and addresses, and the peers for
/// the configuration. Settings Rivulet has no place for (DNS, routing tables, scripts) are
/// named in <see cref="Ignored"/>.
/// </summary>
public sealed class WireGuardConf
{
    public JsonObject Device { get; } = [];
    public JsonObject Shared { get; } = [];
    public List<EndpointDraft.Peer> Peers { get; } = [];
    public List<string> Ignored { get; } = [];

    /// <summary>A line that is neither a section nor a setting, counted from 1.</summary>
    public sealed class LineException(int line) : FormatException(L.F("CannotParseLine", line));

    public static WireGuardConf Parse(string text)
    {
        var conf = new WireGuardConf();
        string? section = null;
        bool found = false;
        int number = 0;
        foreach (string raw in text.ReplaceLineEndings("\n").Split('\n'))
        {
            number++;
            string line = raw.Split('#')[0].Trim();
            if (line.Length == 0) continue;
            if (line is ['[', .., ']'])
            {
                section = line[1..^1].Trim().ToLowerInvariant();
                found |= section is "interface" or "peer";
                if (section == "peer") conf.Peers.Add(new([]));
                continue;
            }
            int at = line.IndexOf('=');
            if (at < 0 || section is null) throw new LineException(number);
            conf.Take(section, line[..at].Trim(), line[(at + 1)..].Trim());
        }
        return found ? conf : throw new FormatException(L.Get("NotAWireGuardConfigurationFile"));
    }

    private void Take(string section, string name, string value)
    {
        string[] list = value.Split(',', StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries);
        long? number = long.TryParse(value, out long n) ? n : null;
        var peer = section == "peer" ? Peers[^1] : null;
        static void Add(JsonObject o, string key, string[] values)
        {
            var all = o[key]?.AsArray() ?? (o[key] = new JsonArray()).AsArray();
            foreach (string v in values) all.Add(v);
        }
        switch (section, name.ToLowerInvariant())
        {
            case ("interface", "privatekey"): Device["private_key"] = value; break;
            case ("interface", "address"): Add(Device, "address", list); break;
            case ("interface", "listenport"): if (number is > 0) Device["listen_port"] = number; break;
            case ("interface", "mtu"): if (number is not null) Shared["mtu"] = number; break;
            case ("peer", "publickey"): peer!.Value["public_key"] = value; break;
            case ("peer", "presharedkey"): peer!.PreSharedKey = value; break;
            case ("peer", "allowedips"): Add(peer!.Value, "allowed_ips", list); break;
            case ("peer", "persistentkeepalive"): if (number is > 0) peer!.Value["persistent_keepalive_interval"] = $"{number}s"; break;
            case ("peer", "endpoint"):
                var (host, port) = FlowRow.Split(value);
                peer!.Value["address"] = host;
                if (int.TryParse(port, out int p)) peer.Value["port"] = p;
                break;
            default:
                if (!Ignored.Contains(name)) Ignored.Add(name);
                break;
        }
    }
}
