using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>What the app remembers of updates from one start to the next, each a version.</summary>
public interface IUpdateMemory
{
    /// <summary>The one whose arrival the user saw in the app.</summary>
    string? Told { get; set; }
    /// <summary>The one Windows told of.</summary>
    string? Notified { get; set; }
    /// <summary>The one that was to take the place of the app that wrote this.</summary>
    string? Tried { get; set; }
}

/// <summary>
/// A newer version of the app: looking for it, getting it, and having the kernel's service put
/// it in place, which ends this app and opens the new one. Without the service the user runs
/// the downloaded installer.
/// </summary>
public sealed class SoftwareUpdate
{
    private readonly KernelStore _store;
    private readonly string _app;
    private readonly IUpdateMemory _memory;
    private readonly Action<string> _open;
    private AppUpdate? _seen;
    private bool _reached;
    /// <summary>The user asked: what the check finds is downloaded too, as the kernel does after its own.</summary>
    private bool _fetches;

    /// <summary>How often it looks whether the version took this one's place: the service tells of nothing before that failed.</summary>
    public TimeSpan Every { get; init; } = TimeSpan.FromSeconds(1);
    /// <summary>How long that can take.</summary>
    public TimeSpan Patience { get; init; } = TimeSpan.FromMinutes(5);

    public event Action? Changed;
    /// <summary>The app was opened again by an update that failed.</summary>
    public event Action? CameBack;

    public UpdateLook? Look { get; private set; }
    /// <summary>The version that is here, to be put in place. It stays while the kernel checks for another one.</summary>
    public AppRelease? Release { get; private set; }
    /// <summary>Whether the kernel checks by itself.</summary>
    public bool Daily => _store.AppUpdate?.Daily == true;
    /// <summary>The user has yet to learn of the version that is here.</summary>
    public bool IsNews => Release is { } r && _memory.Told != r.Version;
    /// <summary>Windows has yet to tell of it.</summary>
    public bool IsUnsaid => IsNews && _memory.Notified != Release!.Version;
    /// <summary>It is being put in place.</summary>
    public bool Busy { get; private set; }
    /// <summary>Why the version that is here did not take the place of this one.</summary>
    public string? Error { get; private set; }
    /// <summary>The license of the version that is here is another one, which the user agrees to in the installer.</summary>
    public bool NeedsConsent => Look?.NeedsConsent == true;
    /// <summary>The service does it; otherwise the user runs the installer.</summary>
    public bool Installs => !NeedsConsent && _store.Info?.Features.Contains(Methods.UpdateInstall.Name) == true;
    public bool CanAsk => _store.Status.IsOpen && !Busy;
    /// <summary>What the kernel has can be put in place now.</summary>
    public bool CanInstall => CanAsk && Release is not null && (Look?.Stage == UpdateStage.Ready || Error is not null);

    /// <param name="app">The version of the app that runs.</param>
    /// <param name="open">Runs the installer at a path.</param>
    public SoftwareUpdate(KernelStore store, string app, IUpdateMemory memory, Action<string> open)
    {
        (_store, _app, _memory, _open) = (store, app, memory, open);
        store.Changed += Follow;
        Follow();
    }

    private AppRelease? Here => Look?.Stage is UpdateStage.Ready or UpdateStage.Failed ? Look.Release : null;

    private void Follow()
    {
        if (ReferenceEquals(_seen, _store.AppUpdate) && _reached == _store.Status.IsOpen) return;
        (_seen, _reached) = (_store.AppUpdate, _store.Status.IsOpen);
        var look = Look = UpdateLook.Of(_store.AppUpdate, _app);
        if (!Busy && look?.Stage != UpdateStage.Checking) Release = Here;
        if (!Busy) Error = look?.Stage == UpdateStage.Failed ? UpdateReason.Of(look.Why) : null;
        if (look?.Stage is UpdateStage.Found)
        {
            if (_fetches) _ = Download();
        }
        else if (look?.Stage is not (UpdateStage.Checking or UpdateStage.Unknown)) _fetches = false;
        Changed?.Invoke();
        if (Busy || _memory.Tried is null || look?.Stage is not (UpdateStage.Current or UpdateStage.Ready or UpdateStage.Failed)) return;
        _memory.Tried = null;
        if (look.Stage == UpdateStage.Failed) CameBack?.Invoke();
    }

    /// <summary>Looks for a newer version, and downloads it.</summary>
    public Task Check()
    {
        _fetches = true;
        return _store.Ask(Methods.UpdateCheck);
    }

    public Task Download()
    {
        _fetches = false;
        return _store.Ask(Methods.UpdateDownload);
    }

    public Task Cancel() => _store.Ask(Methods.UpdateCancel);

    public Task SetDaily(bool on) => _store.Ask(Methods.UpdateSet, new() { Daily = on });

    /// <summary>The user saw that it is here; from now on it waits under the clock.</summary>
    public void Tell()
    {
        if (!IsNews) return;
        _memory.Told = Release!.Version;
        Changed?.Invoke();
    }

    public void Notified()
    {
        if (Release is { } r) _memory.Notified = r.Version;
    }

    /// <summary>Has it take the place of this one: when that goes well, this app ends before the call is over.</summary>
    public async Task Install()
    {
        if (!CanInstall || Release is not { } release) return;
        if (!Installs)
        {
            Run();
            return;
        }
        (Busy, Error) = (true, null);
        Changed?.Invoke();
        string? why = null;
        try
        {
            // What failed before is here still, once the kernel has looked at it again.
            if (Look?.Stage != UpdateStage.Ready && await Recover() is { } lost) why = lost;
            else if (!NeedsConsent)
            {
                _memory.Tried = release.Version;
                await _store.Connection.Call(Methods.UpdateInstall);
                if (await Watch() is { } said) why = UpdateReason.Of(said);
            }
        }
        catch (Exception e) when (e is RpcException or JsonException or IOException)
        {
            // Its reasons are the same as those of what it starts.
            why = UpdateReason.Of(e.Message);
            // It also refuses once it knows that the user has to agree first.
            await _store.LoadUpdate();
            if (NeedsConsent) why = null;
        }
        _memory.Tried = null;
        // What went wrong is said of the version that was tried, whatever the kernel holds now.
        if (why is null) Release = Here;
        (Busy, Error) = (false, why);
        Changed?.Invoke();
    }

    /// <summary>Null once it is ready to be put in place, else what is wrong.</summary>
    private async Task<string?> Recover()
    {
        await Check();
        for (var end = DateTime.UtcNow + Patience; DateTime.UtcNow < end; await Task.Delay(Every))
        {
            switch (Look?.Stage)
            {
                case UpdateStage.Ready: return null;
                case UpdateStage.Checking or UpdateStage.Found or UpdateStage.Downloading: break;
                case var stage: return stage is UpdateStage.Unchecked or UpdateStage.Incomplete ? Look!.Text! : UpdateReason.Of(Look?.Why);
            }
        }
        return UpdateReason.Of(null);
    }

    /// <summary>What went wrong, in the words of whoever did it; null when there is nothing to say.</summary>
    private async Task<string?> Watch()
    {
        for (var end = DateTime.UtcNow + Patience; DateTime.UtcNow < end;)
        {
            await Task.Delay(Every);
            // The kernel is gone for a moment while it is replaced.
            if (_store.Status.IsOpen) await _store.LoadUpdate();
            if (Look?.Stage == UpdateStage.Failed) return Look.Why ?? "";
            if (Look?.Stage == UpdateStage.Current || NeedsConsent) return null;
        }
        return "";
    }

    private void Run()
    {
        if (_store.AppUpdate?.Path is not { } path) return;
        try
        {
            _open(path);
        }
        catch (Exception e) when (e is IOException or System.ComponentModel.Win32Exception)
        {
            // Windows asks before it runs one; a no needs no answer.
            const int refused = 1223;
            if (e is System.ComponentModel.Win32Exception { NativeErrorCode: refused }) return;
            Error = e.Message;
            Changed?.Invoke();
        }
    }
}
