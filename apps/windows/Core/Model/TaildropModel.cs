using Rivulet.Control;

namespace Rivulet;

/// <summary>The inbox belongs to the kernel. Only this running app knows where a copy went.</summary>
public sealed record TaildropArrival(TaildropFile File, string From, string? Path = null, string? Problem = null, bool Direct = false)
{
    public string Id { get; } = Guid.NewGuid().ToString("N");
    public string Title => Path is null ? Taildrop.Leaf(File.Filename) : System.IO.Path.GetFileName(Path);
    public bool Waiting => Path is null && !Direct;
}

public sealed class TaildropModel
{
    private readonly KernelStore _store;
    private readonly Func<string> _downloads;
    private readonly Preferences _preferences;
    private readonly List<TaildropArrival> _files = [];
    private readonly List<TaildropSending> _transfers = [];
    private readonly HashSet<string> _busy = [];
    private readonly HashSet<string> _direct = [];
    private readonly HashSet<string> _told = [];
    private readonly HashSet<TaildropFile> _uncertain = [];
    private Task? _reading;
    private bool _again;
    private int _session;

    public IReadOnlyList<TaildropArrival> Files => _files;
    public IReadOnlyList<TaildropSending> Transfers => _transfers;
    public bool Busy(TaildropArrival item) => _busy.Contains(item.Id);
    public string? Problem { get; private set; }
    public event Action? Changed;
    public event Action<TaildropArrival>? Arrived;
    public event Action<string>? Taken;

    public TaildropModel(KernelStore store, Preferences preferences, Func<string> downloads)
    {
        (_store, _preferences, _downloads) = (store, preferences, downloads);
        store.Want("taildrop", EventKind.TaildropReceived, EventKind.TaildropSending, EventKind.TailscaleStatus);
        store.Reopened += () => _ = Refresh();
        store.Received += notice =>
        {
            switch (notice)
            {
                case Notice.TaildropSending sending: Track(sending.Data); break;
                case Notice.TaildropReceived { Data: var r }:
                    var file = new TaildropFile { Filename = r.Filename, Name = r.Name, Size = r.Size, ReceivedMs = Clock.Now };
                    var item = new TaildropArrival(file, r.From, Direct: _direct.Contains(r.Name));
                    _files.Insert(0, item);
                    if (item.Direct || !Automatic) Tell(item);
                    Changed?.Invoke();
                    _ = Refresh();
                    break;
                case Notice.ProfileChanged:
                    _session++;
                    _files.Clear();
                    _transfers.Clear();
                    _direct.Clear();
                    _told.Clear();
                    _uncertain.Clear();
                    Changed?.Invoke();
                    _ = Refresh();
                    break;
                case Notice.TailscaleStatus { Data: var status }:
                    if (status.Taildrop is { } drop) DirectoryMode(status.Name, drop.ToDirectory);
                    if (status.Taildrop?.Waiting > 0 || _files.Any(a => a.Waiting && a.File.Name == status.Name)) _ = Refresh();
                    break;
            }
        };
    }

    public void DirectoryMode(string name, bool direct)
    {
        if (direct) _direct.Add(name);
        else _direct.Remove(name);
    }

    public bool Automatic => _preferences.TaildropSave;
    public string Folder => _preferences.TaildropFolder ?? _downloads();

    public void Configure(bool automatic, string? folder)
    {
        (_preferences.TaildropSave, _preferences.TaildropFolder) = (automatic, folder);
        _preferences.Save();
        _uncertain.Clear();
        for (int i = 0; i < _files.Count; i++)
            if (_files[i].Waiting) _files[i] = _files[i] with { Problem = null };
        Changed?.Invoke();
        _ = Refresh();
    }

    private void Tell(TaildropArrival item)
    {
        if (_told.Add(item.Id) || !item.Waiting) Arrived?.Invoke(item);
    }

    // Coalesce status changes during a copy. An older listing must not put a file
    // back after it was taken or erase a newer arrival.
    public Task Refresh()
    {
        if (!_store.Status.IsOpen) return Task.CompletedTask;
        if (_reading is not null)
        {
            _again = true;
            return _reading;
        }
        return _reading = Collect();
    }

    private async Task Collect()
    {
        await Task.Yield();
        try
        {
            do
            {
                _again = false;
                int session = _session;
                var list = await _store.Try(Methods.TailscaleFileList, new TaildropQuery());
                if (session != _session || _again) continue;
                Problem = list is null ? L.Get("TaildropListFailed") : null;
                if (list is null)
                {
                    foreach (var a in _files.Where(a => a.Waiting)) Tell(a);
                    Changed?.Invoke();
                    continue;
                }
                var waiting = list.ToDictionary(f => (f.Name, f.Filename));
                _uncertain.IntersectWith(list);
                foreach (var old in _files.Where(a => a.Waiting && !Busy(a)).ToList())
                {
                    if (waiting.Remove((old.File.Name, old.File.Filename), out var f))
                    {
                        if (f != old.File) Replace(old, old with { File = f });
                    }
                    else Remove(old);
                }
                foreach (var f in waiting.Values.OrderBy(f => f.ReceivedMs))
                    if (!_files.Any(a => Busy(a) && a.File.Name == f.Name && a.File.Filename == f.Filename))
                        _files.Insert(0, new(f, "", Problem: _uncertain.Contains(f) ? L.Get("TaildropSaveFailed") : null));
                foreach (var old in _files.Where(a => !a.Waiting).Skip(50).ToList()) Remove(old);
                Changed?.Invoke();
                foreach (var a in _files.Where(a => a.Waiting && !Busy(a)).ToList())
                {
                    if (_session != session) break;
                    if (Automatic && a.Problem is null) await Save(a, automatic: true);
                    else Tell(a);
                }
            } while (_again && _store.Status.IsOpen);
        }
        finally { _reading = null; }
    }

    private void Replace(TaildropArrival old, TaildropArrival? now)
    {
        int index = _files.FindIndex(a => a.Id == old.Id);
        if (index < 0) return;
        if (now is null) _files.RemoveAt(index);
        else _files[index] = now;
        if (old.Waiting && now?.Waiting != true) Taken?.Invoke(old.File.Name);
    }

    private void Remove(TaildropArrival old)
    {
        Replace(old, null);
        _told.Remove(old.Id);
    }

    public async Task SaveAll(string endpoint)
    {
        foreach (var a in _files.Where(a => a.Waiting && a.File.Name == endpoint).ToList()) await Save(a);
    }

    public Task Save(TaildropArrival item, bool automatic = false) => Handle(item, delete: false, automatic);
    public Task Delete(TaildropArrival item) => Handle(item, delete: true, automatic: false);

    private async Task Handle(TaildropArrival item, bool delete, bool automatic)
    {
        if (!item.Waiting || !_files.Contains(item) || !_store.Status.IsOpen || !_busy.Add(item.Id)) return;
        Changed?.Invoke();
        // A listing in progress may predate this operation.
        if (_reading is not null && !automatic) _again = true;
        int session = _session;
        var file = item.File;
        string? temporary = null;
        bool submitted = false;
        try
        {
            if (delete)
            {
                await _store.Connection.Call(Methods.TailscaleFileDelete, new TaildropDelete { Name = file.Name, Filename = file.Filename });
                Remove(item);
                return;
            }
            string folder = Folder;
            if (!Path.IsPathFullyQualified(folder)) throw new IOException();
            string path = Path.Combine(folder, $".rivulet-{Guid.NewGuid():N}.partial");
            using (var output = new FileStream(path, FileMode.CreateNew, FileAccess.ReadWrite, FileShare.None))
            {
                temporary = path;
                if (OperatingSystem.IsWindows())
                {
                    using var zone = new FileStream(path + ":Zone.Identifier", FileMode.CreateNew, FileAccess.Write);
                    zone.Write("[ZoneTransfer]\r\nZoneId=3\r\n"u8);
                }
                submitted = true;
                var result = await _store.Connection.CallFile(Methods.TailscaleFileTake, new TaildropTake { Name = file.Name, Filename = file.Filename }, output);
                output.Flush(flushToDisk: true);
                if (result.Size != (ulong)output.Length) throw new IOException();
            }
            var saved = item with { Path = Taildrop.Place(temporary, file.Filename), Problem = null };
            Replace(item, saved);
            if (automatic && _session == session) Tell(saved);
        }
        catch (Exception e) when (Expected(e))
        {
            // Once take may have succeeded the kernel no longer has its copy. Even
            // on a lost reply or a failed rename, keep the file and offer to reveal it.
            bool refused = e is RpcException error && error.Code is not (ErrorCode.Disconnected or ErrorCode.Timeout or (-32700));
            if (temporary is not null && (!submitted || refused))
            {
                try { File.Delete(temporary); }
                catch (Exception cleanup) when (Expected(cleanup)) { }
                temporary = null;
            }
            if (e is RpcException { Code: ErrorCode.NotFound }) Remove(item);
            else
            {
                var failed = item with { Path = temporary, Problem = temporary is null ? Why(e, delete ? "TaildropDeleteFailed" : "TaildropSaveFailed") : L.Get("TaildropRetained") };
                Replace(item, failed);
                if (temporary is not null && _session == session)
                {
                    // If the server never saw the call, do not retry endlessly.
                    _uncertain.Add(file);
                    _ = Refresh();
                }
                if (automatic && _session == session) Tell(failed);
            }
        }
        finally
        {
            if (_reading is not null && !automatic) _again = true;
            _busy.Remove(item.Id);
            Changed?.Invoke();
        }
    }

    private static bool Expected(Exception e) => e is RpcException or IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException or System.Text.Json.JsonException;

    private static string Why(Exception e, string fallback) => L.Get(e switch
    {
        RpcException { Code: ErrorCode.Forbidden } or UnauthorizedAccessException => "TaildropDenied",
        RpcException { Code: ErrorCode.Unsupported } => "TaildropUpdate",
        RpcException { Code: ErrorCode.InvalidParams } error when error.Message.Contains("SCM_RIGHTS", StringComparison.Ordinal) => "TaildropUpdate",
        RpcException { Code: ErrorCode.InvalidParams } error when error.Message.Contains("file_handle", StringComparison.Ordinal) => "TaildropDenied",
        _ => fallback,
    });

    public async Task Send(string endpoint, TailscalePeer peer, IEnumerable<string> paths)
    {
        if (peer.TaildropTarget != true) return;
        int session = _session;
        foreach (string path in paths)
        {
            if (session != _session || !_store.Status.IsOpen) break;
            string id = "app-" + Guid.NewGuid().ToString("N");
            var transfer = new TaildropSending { Name = endpoint, Filename = Taildrop.Leaf(path), Id = id, Target = peer.Name, State = TaildropSendState.Sending, Sent = 0, Size = 0 };
            try
            {
                if (!Path.IsPathFullyQualified(path) || Path.GetFileName(path) != transfer.Filename ||
                    (File.GetAttributes(path) & (FileAttributes.Directory | FileAttributes.Device | FileAttributes.ReparsePoint)) != 0)
                    throw new IOException();
                using var input = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read);
                transfer = transfer with { Size = (ulong)input.Length };
                Track(transfer);
                await _store.Connection.CallFile(Methods.TailscaleFileSend, new TaildropSend { Name = endpoint, Filename = transfer.Filename, Target = peer.Id, Id = id }, input);
            }
            catch (Exception e) when (Expected(e))
            {
                if (_session != session) return;
                Track(transfer with { State = TaildropSendState.Failed });
                _store.SetError(Why(e, "TaildropSendFailed"));
            }
        }
    }

    public async Task Cancel(TaildropSending transfer)
    {
        if (transfer.State != TaildropSendState.Sending || !_transfers.Contains(transfer)) return;
        try { await _store.Connection.Call(Methods.TailscaleFileCancel, new TaildropCancel { Name = transfer.Name, Id = transfer.Id }); }
        catch (Exception e) when (Expected(e)) { _store.SetError(Why(e, "TaildropCancelFailed")); }
    }

    private void Track(TaildropSending transfer)
    {
        int index = _transfers.FindIndex(t => t.Id == transfer.Id && t.Name == transfer.Name);
        if (index < 0) _transfers.Insert(0, transfer);
        else _transfers[index] = transfer;
        if (_transfers.Count > 50 && _transfers.FindLastIndex(t => t.State != TaildropSendState.Sending) is >= 0 and var done)
            _transfers.RemoveAt(done);
        Changed?.Invoke();
    }
}
