using System.Globalization;
using Rivulet.Control;

namespace Rivulet;

/// <summary>Paired devices in words: how each stands, what follows a configuration here, and who may look at whom.</summary>
public static class DeviceLinks
{
    public enum Tone
    {
        Connected,
        /// <summary>The usual state between two checks: nothing to point out.</summary>
        Idle,
        Away,
        /// <summary>It has to be paired again.</summary>
        Refused,
    }

    private const string CodeStart = "rivulet://pair?";

    private static string Said(string key, params (string Name, string Value)[] args) => Words.Text(TextTable.Message, key, args.ToDictionary(a => a.Name, a => a.Value));

    public static Tone ToneOf(LinkState state) => state switch
    {
        LinkState.Connected => Tone.Connected, LinkState.Asleep or LinkState.Stopped or LinkState.Lost => Tone.Away, LinkState.Removed => Tone.Refused, _ => Tone.Idle,
    };

    /// <summary>`已连接 · 局域网`, or when it last was and why it is away.</summary>
    public static string State(LinkedDevice d, ulong now)
    {
        if (d.State == LinkState.Connected) return Words.Join(L.Get("Connected"), d.Via switch { LinkPath.Lan => Words.Word("link_path", "lan"), LinkPath.Tailnet => "Tailscale", _ => null });
        string key = "link_state." + d.State.Name();
        // A computer has no VPN to turn off: its kernel stops.
        if (d.State == LinkState.Stopped && d.Platform is not (LinkPlatform.Ios or LinkPlatform.Android)) key += "/computer";
        return Words.Text(TextTable.Word, key, new Dictionary<string, string> { ["ago"] = Format.Ago(d.LastSeenMs ?? d.PairedAtMs, now) });
    }

    /// <summary>That a device lets this computer look at it; null when it does not.</summary>
    public static string? Lets(LinkedDevice d) => d.LetsLook == true && d.State != LinkState.Removed ? Said("link_may_look") : null;

    /// <summary>That a device may look at this computer, and that it does or when it last did, and whether it may change it too; null when it may not.</summary>
    public static string? May(LinkedDevice d, bool looks, ulong now) => d.Access is not { } access || d.State == LinkState.Removed ? null
        : Words.Join(Said(access.Manage == true ? "link_lets_manage" : "link_lets_look"), looks ? Said("link_viewing") : access.ViewedAtMs is { } at ? L.F("LastViewed", Format.Ago(at, now)) : null);

    /// <summary>`iPhone 在跟随`, `3 台设备在跟随`; null when nothing follows the configuration.</summary>
    public static string? Followed(string? profile, LinkStatus? links)
    {
        var by = profile is null ? [] : (links?.Devices ?? []).Where(d => d.Role == LinkRole.Guest && d.Follows == profile).ToList();
        return by.Count switch { 0 => null, <= 2 => Said("link_followed", ("devices", string.Join(L.Get("ListSeparator"), by.Select(d => d.Name)))), _ => Said("link_followed/many", ("count", $"{by.Count}")) };
    }

    /// <summary>`跟随「日常」`.</summary>
    public static string Follows(string profile) => Said("link_follows", ("profile", profile));

    /// <summary>When a configuration last became another one. For one that follows a device that is only known while it is in use: its file has nothing but what was added here.</summary>
    public static ulong? Changed(ProfileInfo p, FollowStatus? follow) => p.Follows is null ? p.CurrentMs : p.Current && follow?.Version is { } version ? version.ModifiedAtMs ?? version.ReceivedAtMs : null;

    /// <summary>`书房的 Mac · 日常`, the configuration there only when it is called something else here.</summary>
    public static string Source(FollowSource s, string name) => Words.Join(s.DeviceName, s.Profile != name || s.DeviceName is null ? s.Profile : null);

    /// <summary>Why the newest version is not in use; null while it is.</summary>
    public static string? Problem(FollowStatus f) => f.State == FollowState.Current ? null : f.Problem is { } p ? Text(p)
        : f.State switch { FollowState.Waiting => Words.Reason("follow.pending"), FollowState.Unreachable => Words.Reason("rpc.unreachable"), _ => null };

    /// <summary>Whether the version in use may go on without anybody doing anything: up to date, or the other device is only away.</summary>
    public static bool IsQuiet(FollowState state) => state is FollowState.Current or FollowState.Waiting or FollowState.Unreachable;

    public static string Text(LinkProblem p) => ReasonText.Of(p.Code, p.Params, p.Error);

    /// <summary>What to do about the newest version not being in use; null while waiting does it.</summary>
    public static string? Next(FollowStatus f) => IsQuiet(f.State) || f.Problem is not { } p ? null : ReasonText.Next(p.Code, p.Params);

    /// <summary>Why something added here is not in effect.</summary>
    public static string LeftOut(FollowLeftOut l) =>
        Words.Text(TextTable.Word, "left_out." + l.Cause.Name(), l.Group is { } group ? new Dictionary<string, string> { ["group"] = group } : null);

    /// <summary>The pairing code in a text; null when it is something else.</summary>
    public static string? Code(string text) => text.Trim() is var t && t.StartsWith(CodeStart, StringComparison.OrdinalIgnoreCase) && !t.Any(char.IsWhiteSpace) ? t : null;

    /// <summary>Whether typing on can make a pairing code; true for nothing typed.</summary>
    public static bool BeginsCode(string text) => CodeStart.StartsWith(text.Trim(), StringComparison.OrdinalIgnoreCase);

    /// <summary>The name of the device that shows a code.</summary>
    public static string? CodeDevice(string code)
    {
        string? name = code.Split('?', 2).ElementAtOrDefault(1)?.Split('&').FirstOrDefault(p => p.StartsWith("n=", StringComparison.Ordinal))?[2..];
        return name is not null && Uri.UnescapeDataString(name).Trim() is { Length: > 0 } said ? said : null;
    }

    /// <summary>`4:32`, the time left.</summary>
    public static string Left(ulong until, ulong now) => TimeSpan.FromSeconds(until > now ? Math.Ceiling((until - now) / 1000.0) : 0).ToString("m\\:ss", CultureInfo.InvariantCulture);

    /// <summary>
    /// The command that looks at a device, to paste into a terminal: by its name, or by its
    /// identifier when the name would not name it alone or a terminal would read more into it.
    /// </summary>
    /// <param name="program">Where the program is, for a terminal that does not find `rivulet`.</param>
    public static string Command(LinkedDevice d, LinkStatus? links, string? program = null)
    {
        bool plain = !d.Name.StartsWith('-') && !d.Name.Any(c => char.IsControl(c) || "\"$`%".Contains(c)) && !(links?.Devices ?? []).Any(o => o.Id != d.Id && o.Name == d.Name);
        string target = plain ? d.Name : d.Id, quoted = target.All(c => char.IsLetterOrDigit(c) || c is '_' or '-' or '.') ? target : $"\"{target}\"";
        return $"{(program is null ? "rivulet" : $"& \"{program}\"")} --device{(target.StartsWith('-') ? "=" : " ")}{quoted} status";
    }
}

/// <summary>
/// A paired device. Two computers can each follow the other: each way is paired on its own,
/// and `link.status` then has the device twice.
/// </summary>
/// <param name="Guest">As one that follows this computer.</param>
/// <param name="Host">As one this computer follows.</param>
public sealed record LinkPeer(LinkedDevice? Guest, LinkedDevice? Host)
{
    /// <summary>The way that says most about how it stands now.</summary>
    public LinkedDevice Device => new[] { Guest, Host }.OfType<LinkedDevice>().OrderByDescending(d => d.State == LinkState.Connected).ThenByDescending(d => d.LastSeenMs ?? 0).First();
    public string Id => Device.Id;

    /// <summary>The devices of a status, each once, in its order.</summary>
    public static IReadOnlyList<LinkPeer> All(LinkStatus status) =>
        [.. status.Devices.GroupBy(d => d.Id).Select(ways => new LinkPeer(ways.FirstOrDefault(d => d.Role != LinkRole.Host), ways.FirstOrDefault(d => d.Role == LinkRole.Host)))];
}
