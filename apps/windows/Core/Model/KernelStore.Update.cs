using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

public sealed partial class KernelStore
{
    private int _updateRead;

    /// <summary>How the app's own update stands; null for a kernel that knows of none, and until it is read.</summary>
    public AppUpdate? AppUpdate { get; private set; }

    public Task LoadUpdate() => ReadUpdate(() => Connection.Call(Methods.UpdateStatus));

    /// <summary>Asks for something to be done about the update; the answer is how it stands then.</summary>
    internal async Task Ask(RpcMethod<Empty, AppUpdate> method)
    {
        if (!await ReadUpdate(() => Connection.Call(method))) await LoadUpdate();
    }

    internal async Task Ask(RpcMethod<UpdateSettings, AppUpdate> method, UpdateSettings settings)
    {
        if (!await ReadUpdate(() => Connection.Call(method, settings))) await LoadUpdate();
    }

    private async Task<bool> ReadUpdate(Func<Task<AppUpdate>> call)
    {
        int read = ++_updateRead;
        AppUpdate? answer = null;
        try
        {
            answer = await call();
        }
        catch (RpcException e) when (e.Code is ErrorCode.Disconnected)
        {
            // The kernel went meanwhile: what was known holds until the next one is asked.
            return true;
        }
        catch (Exception e) when (e is RpcException or JsonException or IOException)
        {
            // Nothing is known of a kernel that cannot say.
        }
        // An event told meanwhile is newer.
        if (read != _updateRead) return true;
        SetUpdate(answer);
        return answer is not null;
    }

    private void SetUpdate(AppUpdate? update)
    {
        _updateRead++;
        AppUpdate = update;
        Raise();
    }
}
