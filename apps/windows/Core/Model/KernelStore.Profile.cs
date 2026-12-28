using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>A store of one configuration that is not in use: what its file holds, and nothing that runs.</summary>
public sealed partial class KernelStore
{
    private readonly KernelStore? _live;
    private int _listRead;

    /// <summary>The configuration `profile`, which is not in use: the pages' models read and change it through this as they do the one in use through its store.</summary>
    public KernelStore(string profile, KernelStore live) : this(new ProfileConnection(live.Connection, profile)) => (Profile, _live, Status) = (profile, live, live.Status);

    /// <summary>Its name, when it is not the configuration in use.</summary>
    public string? Profile { get; }
    /// <summary>Whether this is the configuration in use, which has figures, tests and selections.</summary>
    public bool Runs => _live is null;
    /// <summary>Why nothing is asked of it any more: it is in use now, or not there under its name.</summary>
    public string? Ended { get; private set; }
    /// <summary>Whether that is because it is in use.</summary>
    public bool InUseNow { get; private set; }
    /// <summary>The provider that supplies a configuration not in use.</summary>
    public ManagedStatus? Provider { get; private set; }
    /// <summary>Changes with everything the configuration can say about itself.</summary>
    public ulong? Generation => Runs ? Info?.Generation : Config?.Generation;

    /// <summary>Follows what becomes of a configuration not in use while it is open.</summary>
    public void Watch()
    {
        if (_live is not { } live) return;
        live.Changed += Mirror;
        live.Received += HearList;
        live.Reopened += Look;
        Look();
    }

    public void Rest()
    {
        if (_live is not { } live) return;
        live.Changed -= Mirror;
        live.Received -= HearList;
        live.Reopened -= Look;
        _listRead++;
    }

    private void Mirror()
    {
        if (Status == _live!.Status) return;
        Status = _live.Status;
        Raise();
    }

    private void HearList(Notice notice)
    {
        if (notice is Notice.ProfileListChanged or Notice.ProfileChanged or Notice.ConfigApplied) Look();
    }

    /// <summary>Whether it is still there and still not in use, and what it holds now.</summary>
    private async void Look()
    {
        int read = ++_listRead;
        if (await _live!.Try(Methods.ProfileList) is not { } list || read != _listRead) return;
        var there = list.FirstOrDefault(p => p.Name == Profile);
        string? ended = there is { Current: false } ? null
            : Words.Text(TextTable.Message, there is null ? "profile_other_gone" : "profile_other_used", new Dictionary<string, string> { ["name"] = Profile! });
        if (ended != Ended)
        {
            (Ended, InUseNow) = (ended, there is not null);
            ((ProfileConnection)Connection).End(ended);
            Raise();
        }
        if (ended is null) await LoadConfig();
    }

    private async Task LoadConfig(KernelStore live)
    {
        int read = ++_configRead;
        if (live.Catalog.IsEmpty) await live.LoadConfig();
        var status = Try(Methods.ManagedStatus);
        var view = await Try(Methods.ConfigGet);
        var provider = await status;
        if (view is null || read != _configRead) return;
        (Catalog, Device, Info, Provider, Config) = (live.Catalog, live.Device, live.Info, provider, view);
        Summary = new(view.Config, Catalog);
        Runtime = Still(view.Config, view.Subscriptions ?? new Dictionary<string, IReadOnlyList<SubscriptionNode>>());
        Raise();
    }

    /// <summary>What a configuration that does not run has of a state: its groups with their members, and the nodes of its subscriptions. Nothing is chosen, tested or in use.</summary>
    internal static RuntimeState Still(JsonElement config, IReadOnlyDictionary<string, IReadOnlyList<SubscriptionNode>> subscriptions)
    {
        IReadOnlyList<string> Of(string source) => [.. (subscriptions.GetValueOrDefault(source) ?? []).Select(n => n.Name)];
        IReadOnlyList<string> Taken(string source, JsonElement filter)
        {
            var all = Of(source);
            string Short(string tag) => Nodes.Short(tag, [source]);
            var passing = GroupPick.Passing(all.Select(Short), DeviceShape.Text(filter, "include") ?? "", DeviceShape.Text(filter, "exclude") ?? "")?.ToHashSet() ?? [];
            var kept = all.Where(n => passing.Contains(Short(n))).DefaultIfEmpty("block");
            return [.. DeviceShape.Text(filter, "sort") == "name" ? kept.Order(StringComparer.Ordinal) : kept];
        }
        var groups = new Dictionary<string, GroupStatus>();
        foreach (var group in DeviceShape.List(config, "groups"))
        {
            if (DeviceShape.Text(group, "name") is not { } name) continue;
            var members = DeviceShape.List(group, "members").SelectMany(m => m.ValueKind == JsonValueKind.String ? [m.GetString()!] : DeviceShape.Text(m, "subscription") is { } source ? Taken(source, m) : []);
            var kind = WireEnum<GroupKind>.Parse(DeviceShape.Text(group, "type") ?? GroupKind.Selector.Name());
            groups[name] = new() { InUse = false, Kind = kind, Manual = kind == GroupKind.Selector, Members = [.. members.Distinct()] };
        }
        foreach (var source in DeviceShape.List(config, "subscriptions"))
            if (DeviceShape.Text(source, "name") is { } name && DeviceShape.Get(source, "create_group") is not { ValueKind: JsonValueKind.False } && !groups.ContainsKey(name))
                groups[name] = new() { InUse = false, Kind = GroupKind.Selector, Manual = true, Members = Of(name) };
        return new() { Components = [], Groups = groups, Mode = "rule", Selectors = new Dictionary<string, string>(), Subscriptions = subscriptions };
    }
}
