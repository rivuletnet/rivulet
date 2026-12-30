using System.Net;
using System.Net.NetworkInformation;
using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;
using Rivulet.Control;
using Windows.Networking.Connectivity;

namespace Rivulet.App;

/// <summary>Reads only the connected profile on the adapter that matches the kernel's route. No Wi-Fi scan or location request.</summary>
internal static class NetworkProfile
{
    public static Task<string?> Read(NetworkIdentity network) => Task.Run(() =>
    {
        try
        {
            if (NetworkAdapters.Find(network, Gateways()) is not { } id) return null;
            foreach (var profile in NetworkInformation.GetConnectionProfiles())
            {
                if (profile.NetworkAdapter?.NetworkAdapterId != id || profile.GetNetworkConnectivityLevel() == NetworkConnectivityLevel.None) continue;
                if (network.Kind == NetworkKind.Wifi && profile.IsWlanConnectionProfile)
                    return profile.WlanConnectionProfileDetails?.GetConnectedSsid();
                if (network.Kind == NetworkKind.Wired && !profile.IsWlanConnectionProfile && !profile.IsWwanConnectionProfile)
                    return profile.ProfileName;
            }
        }
        catch (Exception e) when (e is NetworkInformationException or COMException or UnauthorizedAccessException or InvalidOperationException)
        {
            // The adapter went away or Windows will not tell us its name.
        }
        return null;
    });

    private static IEnumerable<(Guid, NetworkInterfaceType, IPAddress)> Gateways()
    {
        foreach (var nic in NetworkInterface.GetAllNetworkInterfaces())
        {
            if (nic.OperationalStatus != OperationalStatus.Up || !Guid.TryParse(nic.Id, out var id)) continue;
            foreach (var gateway in nic.GetIPProperties().GatewayAddresses)
                yield return (id, nic.NetworkInterfaceType, gateway.Address);
        }
    }

    public static void Watch(KernelStore store, DispatcherQueue queue)
    {
        try
        {
            NetworkInformation.NetworkStatusChanged += sender => queue.TryEnqueue(() => _ = store.RefreshNetworkName());
        }
        catch (Exception e) when (e is COMException or UnauthorizedAccessException)
        {
            // The kernel's own network changes still trigger a read.
        }
    }
}
