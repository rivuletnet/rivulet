using System.Net;
using System.Net.NetworkInformation;
using Rivulet.Control;

namespace Rivulet.Tests;

[Collection("clock")]
public class NetworkNameTests
{
    private static readonly NetworkIdentity Wifi = new() { Id = "home", Kind = NetworkKind.Wifi, Gateway = "192.168.1.1", Name = "Wi-Fi · 192.168.1.1" };
    private static readonly NetworkIdentity Wired = new() { Id = "work", Kind = NetworkKind.Wired, Gateway = Wifi.Gateway, Name = "Ethernet · 192.168.1.1" };

    [Fact]
    public void AProfileMustMatchTheInterfaceKindAndGatewayUnambiguously()
    {
        var wifi = Guid.NewGuid();
        var ethernet = Guid.NewGuid();
        var gateway = IPAddress.Parse(Wifi.Gateway!);
        (Guid, NetworkInterfaceType, IPAddress)[] routes =
        [
            (Guid.NewGuid(), NetworkInterfaceType.Tunnel, gateway),
            (ethernet, NetworkInterfaceType.Ethernet, gateway),
            (Guid.NewGuid(), NetworkInterfaceType.Wireless80211, IPAddress.Parse("10.0.0.1")),
            (wifi, NetworkInterfaceType.Wireless80211, gateway),
        ];
        Assert.Equal(wifi, NetworkAdapters.Find(Wifi, routes));
        Assert.Equal(ethernet, NetworkAdapters.Find(Wired, routes));
        Assert.Null(NetworkAdapters.Find(Wifi with { Gateway = null }, routes));
        Assert.Null(NetworkAdapters.Find(Wifi with { Kind = NetworkKind.Other }, routes));
        Assert.Null(NetworkAdapters.Find(Wifi, [.. routes, (Guid.NewGuid(), NetworkInterfaceType.Wireless80211, gateway)]));
        Assert.Equal(wifi, NetworkAdapters.Find(Wifi with { Gateway = "fe80::1" }, [(wifi, NetworkInterfaceType.Wireless80211, IPAddress.Parse("fe80::1%8"))]));
    }

    [Fact]
    public async Task ANetworkChangeDuringStartupDoesNotLoseTheInitialSnapshot()
    {
        var sample = await Sample.Open("unnamed");
        var store = new KernelStore(sample.Store.Connection, _ => Task.FromResult<string?>("书房"));
        store.Handle(new KernelSignal.Status(new ConnectionStatus.Open()));
        sample.Late = Methods.DaemonInfo.Name;
        var initial = store.LoadInfo();
        var change = new Notice.NetworkChanged { Generation = 1, Data = new() { Change = NetworkChangeKind.Started, Network = sample.Store.Info!.Network } };
        store.Handle(new KernelSignal.Update(new Update.Event { EventValue = change }));
        await initial;
        await Sample.Until(() => store.NetworkName(change.Data.Network!.Id) == "书房");
        Assert.Equal(sample.Store.Info.Network, store.Info?.Network);
    }

    [Fact]
    public async Task TheLocalNameIsOnlyForDisplayOnTheCurrentNetwork()
    {
        var sample = await Sample.Open();
        string? name = "书房 5G";
        var store = new KernelStore(sample.Store.Connection, _ => Task.FromResult<string?>(name));
        store.Handle(new KernelSignal.Status(new ConnectionStatus.Open()));
        await store.LoadInfo();
        using var home = new HomeModel(store);
        HomeNetwork Shown() => home.Readings(3).Network;
        void Tell(Notice notice) => store.Handle(new KernelSignal.Update(new Update.Event { EventValue = notice }));
        void Change(NetworkIdentity? network) => Tell(new Notice.NetworkChanged { Generation = 1, Data = new() { Change = NetworkChangeKind.Interface, Network = network } });
        Change(Wifi);
        Assert.Equal(name, Shown().Name);
        Assert.Equal(name, store.NetworkName(Wifi.Id));
        Assert.Same(Wifi, Shown().Identity);
        Assert.Null(store.Networks[Wifi.Id].WifiName);
        Tell(new Notice.NetworkNamed { Generation = 1, Data = Wifi with { NameSource = NetworkNameSource.User, Name = "家里" } });
        Assert.Equal("家里", Shown().Name);
        Assert.Equal(name, store.NetworkFallback(Shown().Identity!));
        Tell(new Notice.NetworkNamed { Generation = 1, Data = Wifi });
        Assert.Equal(name, Shown().Name);
        name = null;
        await store.RefreshNetworkName();
        Assert.Equal(Wifi.Name, Shown().Name);

        name = "Office";
        Change(Wired);
        Assert.Equal(name, Shown().Name);
        Assert.Equal(Wifi.Name, store.NetworkName(Wifi.Id));
        name = " ";
        await store.RefreshNetworkName();
        Assert.Equal("有线 · 192.168.1.1", Shown().Name);
        Change(null);
        Assert.Null(Shown().Name);
        Assert.DoesNotContain(sample.Asked, p => p is WifiNameReport or NetworkNaming);
    }

    [Fact]
    public async Task AReadOvertakenByAnotherOrByDisconnectCannotNameTheNetwork()
    {
        var sample = await Sample.Open();
        var reply = new TaskCompletionSource<string?>();
        var store = new KernelStore(sample.Store.Connection, _ => reply.Task) { Info = sample.Store.Info! with { Network = Wifi } };
        store.Handle(new KernelSignal.Status(new ConnectionStatus.Open()));
        var first = reply;
        var reading = store.RefreshNetworkName();
        reply = new();
        reply.SetResult("New");
        await store.RefreshNetworkName();
        first.SetResult("Old");
        await reading;
        Assert.Equal("New", store.NetworkName(Wifi.Id));

        reply = new();
        reading = store.RefreshNetworkName();
        store.Handle(new KernelSignal.Status(new ConnectionStatus.Stopped()));
        reply.SetResult("Late");
        await reading;
        Assert.Equal(Wifi.Name, store.NetworkName(Wifi.Id));
    }
}
