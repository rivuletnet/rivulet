using System.Net;
using System.Net.NetworkInformation;
using Rivulet.Control;

namespace Rivulet;

/// <summary>The kernel chooses the default route, excluding its tunnel. Its network ID is local to the kernel, not a Windows adapter ID.</summary>
public static class NetworkAdapters
{
    public static Guid? Find(NetworkIdentity network, IEnumerable<(Guid Id, NetworkInterfaceType Type, IPAddress Gateway)> routes)
    {
        if (!IPAddress.TryParse(network.Gateway, out var gateway)) return null;
        var expected = network.Kind switch
        {
            NetworkKind.Wifi => NetworkInterfaceType.Wireless80211,
            NetworkKind.Wired => NetworkInterfaceType.Ethernet,
            _ => (NetworkInterfaceType?)null,
        };
        var bytes = gateway.GetAddressBytes();
        Guid? found = null;
        foreach (var (id, type, address) in routes)
        {
            // The kernel gives IPv6 gateways without their scope. Two matches on different interfaces are ambiguous.
            if (type != expected || !bytes.AsSpan().SequenceEqual(address.GetAddressBytes())) continue;
            if (found is not null && found != id) return null;
            found = id;
        }
        return found;
    }
}
