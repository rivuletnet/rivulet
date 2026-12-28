namespace Rivulet;

/// <summary>Lives past the flyout or page. A switch consumes the same draft as focus loss.</summary>
public sealed class PortEditor(KernelStore store, bool panel)
{
    public string? Draft { get; set; }
    private Task _writing = Task.CompletedTask;

    public Task Finish(bool? enabled = null, string? listen = null)
    {
        int? port = int.TryParse(Draft, out int p) && p is >= 1 and <= 65535 ? p : null;
        Draft = null;
        if (port == null && enabled == null && listen == null) return _writing;
        return _writing = store.SetDevice(device =>
        {
            var address = panel ? DeviceShape.Panel(device) : null;
            var current = panel ? address?.Port : DeviceShape.ProxyPortOf(device);
            if (enabled == null && (current == null || ((port == null || port == current) && (listen == null || listen == address?.Listen)))) return null;
            return panel ? DeviceShape.TogglePanel(enabled, device, port, listen) : DeviceShape.ToggleProxy(enabled, device, port);
        });
    }
}
