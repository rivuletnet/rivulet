using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>The sample's paired devices, and the computer whose configuration it can follow.</summary>
internal static class SampleLinks
{
    private const string Status = "link.status", Now = "follow.status";
    /// <summary>What the other computer supplies, under what was added here.</summary>
    private const string Theirs = "follow.theirs";
    public const string HostId = "id-study-mac", HostName = "书房的 Mac";
    /// <summary>A code the sample's computer could show; one with `expired` in it is too old.</summary>
    public const string Code = "rivulet://pair?v=1&k=c2FtcGxl&s=c2VjcmV0&p=27843&a=192.0.2.10&n=%E4%B9%A6%E6%88%BF%E7%9A%84%20Mac";

    private static JsonNode Node<T>(T value) => JsonSerializer.SerializeToNode(value, Wire.Options)!;
    private static LinkStatus Read(JsonObject answers) => answers[Status].Deserialize<LinkStatus>(Wire.Options)!;
    private static void Write(JsonObject answers, LinkStatus status) => answers[Status] = Node(status);

    private static LinkedDevice Host(LinkState state = LinkState.Connected) => new()
    {
        Id = HostId, Name = HostName, Platform = LinkPlatform.Macos, Role = LinkRole.Host, State = state, PairedAtMs = Clock.Now - 12 * 86_400_000UL,
        LastSeenMs = Clock.Now, Via = state == LinkState.Connected ? LinkPath.Lan : null,
    };

    /// <summary>The devices that do not let this computer follow them, by identifier.</summary>
    private const string Closed = "link.closed";

    public static void Fill(JsonObject answers)
    {
        answers[Now] ??= null;
        answers[Closed] = new JsonArray();
    }

    /// <summary>Devices that may look at this computer, one that does now or just stopped, and one that may change it, lets this computer look at it and is away.</summary>
    public static void Look(JsonObject answers, bool lately)
    {
        var links = Read(answers);
        var (phone, other) = (links.Devices[0], links.Devices[1]);
        Write(answers, links with
        {
            Devices =
            [
                phone with { Access = new() { ViewedAtMs = Clock.Now - (lately ? 100_000UL : 1_000) }, LetsLook = null }, other with { Access = new() { ViewedAtMs = Clock.Now - 26 * 60_000 } },
                Host(LinkState.Lost) with { Access = new() { Manage = true, ViewedAtMs = Clock.Now - 12 * 60_000 }, LetsLook = true, LastSeenMs = Clock.Now - 12 * 60_000 },
                .. links.Devices.Skip(2),
            ],
        });
        answers[Closed]!.AsArray().Add(HostId);
        answers[Methods.AttentionList.Name] = new JsonArray(Node<AttentionItem>(lately ? Stopped(Viewing(phone), Clock.Now - 100_000) : Viewing(phone)));
    }

    /// <summary>The same once it has not looked for a while.</summary>
    public static AttentionItem.DeviceViewing Stopped(AttentionItem.DeviceViewing item, ulong looked) => item with { Text = "conclusion.device_viewing/lately", UpdatedMs = Clock.Now, Data = item.Data with { LookedMs = looked } };

    /// <summary>A device looks at this computer.</summary>
    public static AttentionItem.DeviceViewing Viewing(LinkedDevice d) => new()
    {
        Key = "device_viewing:" + d.Id, Level = AttentionLevel.Notice, ConclusionLevel = ConclusionLevel.Passing, Text = "conclusion.device_viewing", SinceMs = Clock.Now - 240_000, UpdatedMs = Clock.Now - 240_000,
        Buttons = [ConclusionButton.OpenDevice], Data = new() { Device = d.Id, Name = d.Name, Viewer = d.Platform == LinkPlatform.Ios ? "iOS App" : null },
    };

    /// <summary>The configuration in use follows the one of the computer in the study.</summary>
    public static void Follow(JsonObject answers, bool refused)
    {
        var links = Read(answers);
        Write(answers, links with { Devices = [.. links.Devices, Host()] });
        Begin(answers, new FollowStart { Device = HostId, Profile = "日常", Name = null });
        var view = answers["config.get"]!;
        var file = view["file"]!["config"]!;
        JsonNode Mine(string section, string name) => view["config"]![section]!.AsArray().First(c => FieldText.Text(c!["name"]) == name)!.DeepClone();
        file["nodes"] = new JsonArray(Mine("nodes", "us-naive"));
        file["subscriptions"] = new JsonArray(Mine("subscriptions", "airport"));
        file["groups"] = new JsonArray(new JsonObject { ["name"] = "proxy", ["members"] = new JsonArray("us-naive") });
        foreach (var (section, name) in new[] { ("nodes", "us-naive"), ("subscriptions", "airport") }) answers[Theirs]![section]!.AsArray().RemoveAll(c => FieldText.Text(c!["name"]) == name);
        if (refused)
        {
            var taken = Mine("nodes", "hk-naive");
            taken["server"] = "mine.example.net:443";
            file["nodes"]!.AsArray().Add(taken);
            var status = answers[Now].Deserialize<FollowStatus>(Wire.Options)!;
            answers[Now] = Node(status with
            {
                State = FollowState.Refused, Refused = new() { Id = "b", ReceivedAtMs = Clock.Now - 540_000 },
                Problem = new() { Code = ReasonCode.FollowFileMissing, Error = "missing", Params = new Dictionary<string, JsonElement> { ["path"] = Wire.Write("rules/work.json") } },
                LeftOut =
                [
                    new() { Cause = FollowLeftOutCause.NameTaken, Kind = FollowAdded.Node, Name = "hk-naive" },
                    new() { Cause = FollowLeftOutCause.GroupGone, Group = "work", Kind = FollowAdded.Node, Name = "us-naive" },
                ],
            });
        }
        view["file"]!["text"] = SampleConfig.Text(file);
    }

    private static JsonNode Begin(JsonObject answers, FollowStart start)
    {
        var view = answers["config.get"]!;
        string name = start.Name ?? start.Profile;
        answers[Theirs] = view["config"]!.DeepClone();
        view["file"]!["config"] = new JsonObject { ["follow"] = new JsonObject { ["device"] = start.Device, ["profile"] = start.Profile } };
        view["file"]!["text"] = SampleConfig.Text(view["file"]!["config"]!);
        view["file"]!["profile"] = name;
        var source = new FollowSource { Device = start.Device, DeviceName = HostName, Profile = start.Profile };
        var list = answers["profile.list"]!.AsArray();
        list.RemoveAll(p => FieldText.Text(p!["name"]) == name);
        foreach (var p in list) p!["current"] = false;
        list.Insert(0, Node(new ProfileInfo { Name = name, Current = true, ModifiedAtMs = Clock.Now, Follows = source }));
        return answers[Now] = Node(new FollowStatus
        {
            Name = name, Source = source, State = FollowState.Current, CheckedAtMs = Clock.Now - 120_000,
            Version = new() { Id = "a", ModifiedAtMs = Clock.Now - 3 * 3_600_000, ReceivedAtMs = Clock.Now - 3 * 3_600_000 },
        });
    }

    /// <summary>The kernel keeps no group that adds nothing, and nothing in a group that is gone.</summary>
    public static void Tidy(JsonNode file)
    {
        if (file["follow"] is null || file["groups"] is not JsonArray groups) return;
        var there = ComponentChange.Names(file.Deserialize<JsonElement>());
        foreach (var g in groups)
            if (g!["members"] is JsonArray list)
            {
                list.RemoveAll(m => !there.Contains(FieldText.Text(m is JsonObject o ? o["subscription"] : m)));
                if (list.Count == 0) g.AsObject().Remove("members");
            }
        groups.RemoveAll(g => g!.AsObject().Count == 1);
    }

    /// <summary>The other computer's configuration with what the file adds; null for one that follows none.</summary>
    public static JsonNode? Whole(JsonObject answers)
    {
        var file = answers["config.get"]!["file"]!["config"]!;
        if (file["follow"] is null || answers[Theirs] is not { } theirs) return null;
        var o = theirs.DeepClone();
        o["follow"] = file["follow"]!.DeepClone();
        foreach (string section in new[] { "nodes", "endpoints", "subscriptions" })
            foreach (var added in file[section]?.AsArray() ?? [])
            {
                var list = o[section]?.AsArray() ?? (o[section] = new JsonArray()).AsArray();
                if (!list.Any(c => FieldText.Text(c!["name"]) == FieldText.Text(added!["name"]))) list.Add(added!.DeepClone());
            }
        foreach (var more in file["groups"]?.AsArray() ?? [])
            if (o["groups"]!.AsArray().FirstOrDefault(g => FieldText.Text(g!["name"]) == FieldText.Text(more!["name"])) is { } group)
                foreach (var member in more!["members"]?.AsArray() ?? [])
                    group["members"]!.AsArray().Add(member!.DeepClone());
        return o;
    }

    public static void EndPairing(JsonObject answers, LinkPairingState state, LinkedDevice? by)
    {
        var links = Read(answers);
        Write(answers, links with { Pairing = links.Pairing! with { State = state, Device = by?.Id }, Devices = by is null ? links.Devices : [.. links.Devices, by] });
    }

    private static RpcException Refused(ReasonCode code, params (string Name, string Value)[] args) => new(ErrorCode.Unreachable, code.Name(), code, args.ToDictionary(a => a.Name, a => Wire.Write(a.Value)));

    private static IReadOnlyList<LinkProfile> Profiles(JsonObject answers)
    {
        var follow = answers[Now]?.Deserialize<FollowStatus>(Wire.Options);
        LinkProfile One(string name, bool current, ulong ago) => new() { Name = name, Current = current, ModifiedAtMs = Clock.Now - ago, FollowedBy = follow?.Source.Profile == name ? follow.Name : null };
        return [One("日常", true, 3 * 3_600_000), One("出差", false, 6 * 86_400_000UL)];
    }

    public static JsonNode? Answer(JsonObject answers, string method, object? parameters)
    {
        var links = Read(answers);
        LinkStatus Changed(string id, Func<LinkedDevice, LinkedDevice?> change) => links with { Devices = [.. links.Devices.Select(d => d.Id == id ? change(d) : d).OfType<LinkedDevice>()] };
        switch (parameters)
        {
            case LinkPair:
                var code = new LinkCode { Code = Code.Replace(Uri.EscapeDataString(HostName), "DESKTOP-SAMPLE", StringComparison.Ordinal), ExpiresMs = Clock.Now + 300_000 };
                Write(answers, links with { Pairing = new() { State = LinkPairingState.Waiting, ExpiresMs = code.ExpiresMs } });
                return Node(code);
            case LinkJoin join:
                if (DeviceLinks.Code(join.Code) is null) throw Refused(ReasonCode.LinkCodeInvalid);
                if (join.Code.Contains("expired", StringComparison.Ordinal)) throw Refused(ReasonCode.LinkCodeExpired);
                var host = Host() with { Name = DeviceLinks.CodeDevice(join.Code) ?? HostName };
                Write(answers, links with { Devices = [.. links.Devices.Where(d => d.Id != host.Id), host] });
                var closed = answers[Closed]!.AsArray();
                closed.RemoveAll(id => FieldText.Text(id) == host.Id);
                if (!join.Follow) closed.Add(host.Id);
                return Node(new LinkJoined { Device = host, Profiles = join.Follow ? Profiles(answers) : [] });
            case LinkRename rename:
                Write(answers, Changed(rename.Device, d => d with { Name = rename.Name.Length > 0 ? rename.Name : d.Name }));
                return Node(Read(answers).Devices.First(d => d.Id == rename.Device));
            case LinkTarget target when method == Methods.LinkAllow.Name:
                Write(answers, Changed(target.Device, d => d with { Access = new() }));
                return Node(Read(answers).Devices.First(d => d.Id == target.Device));
            case LinkTarget target when method == Methods.LinkDisallow.Name:
                Write(answers, Changed(target.Device, d => d with { Access = null }));
                return Node(Read(answers).Devices.First(d => d.Id == target.Device));
            case LinkTarget target when method == Methods.LinkAllowFollow.Name || method == Methods.LinkDisallowFollow.Name:
                Write(answers, Changed(target.Device, d => d.Role == LinkRole.Guest ? d with { MayFollow = method == Methods.LinkAllowFollow.Name } : d));
                return Node(Read(answers).Devices.First(d => d.Id == target.Device));
            case LinkTarget target when method == Methods.LinkRemove.Name:
                Write(answers, Changed(target.Device, _ => null));
                return new JsonObject();
            case LinkTarget target when method == Methods.LinkProfiles.Name && answers[Closed]!.AsArray().Any(id => FieldText.Text(id) == target.Device):
                throw Refused(ReasonCode.FollowNotAllowed, ("device", links.Devices.First(d => d.Id == target.Device).Name), ("here", "DESKTOP-SAMPLE"));
            case LinkTarget when method == Methods.LinkProfiles.Name: return Node(Profiles(answers));
            case FollowStart start: return Begin(answers, start);
            case ProfileName:
                answers[Now] = null;
                var view = answers["config.get"]!;
                view["config"]!.AsObject().Remove("follow");
                view["file"]!["config"] = view["config"]!.DeepClone();
                view["file"]!["text"] = SampleConfig.Text(view["config"]!);
                foreach (var p in answers["profile.list"]!.AsArray()) if (p!["current"]!.GetValue<bool>()) p.AsObject().Remove("follows");
                return new JsonObject();
        }
        if (method == Methods.LinkCancelPairing.Name)
        {
            Write(answers, links with { Pairing = null });
            return new JsonObject();
        }
        if (method == Methods.FollowUpdate.Name && answers[Now] is { } status) status["checked_at_ms"] = Clock.Now;
        return answers[method == Methods.FollowUpdate.Name ? Now : method];
    }
}
