using System.Buffers;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Threading.Channels;

namespace Rivulet.Control;

/// <summary>
/// JSON-RPC 2.0 over an <see cref="IKernelTransport"/>: requests with timeouts, the event
/// subscription, and reconnection with backoff. The same protocol the command line, the
/// panel and the other apps use.
/// </summary>
public sealed partial class RpcConnection(IKernelTransport transport, RpcConnection.Settings? settings = null) : IKernelConnection
{
    /// <param name="Timeout">Per-request timeout.</param>
    /// <param name="RetryMin">First delay between reconnection attempts; it doubles up to `RetryMax`.</param>
    public sealed record Settings(TimeSpan Timeout, TimeSpan RetryMin, TimeSpan RetryMax)
    {
        public TimeSpan TakeTimeout { get; init; } = TimeSpan.FromMinutes(10);
        public TimeSpan SendTimeout { get; init; } = TimeSpan.FromSeconds(30);
        public static readonly Settings Default = new(TimeSpan.FromSeconds(15), TimeSpan.FromMilliseconds(500), TimeSpan.FromSeconds(15));
    }

    private abstract class Pending(byte[] frame)
    {
        public readonly byte[] Frame = frame;
        public bool Sent;
        /// <summary>Reads the result, null when the answer has none.</summary>
        public abstract void Answer(ReadOnlySequence<byte>? result);
        public abstract void Fail(RpcException error);
    }

    private sealed class Pending<R>(string method, byte[] frame) : Pending(frame)
    {
        public readonly TaskCompletionSource<R> Reply = new(TaskCreationOptions.RunContinuationsAsynchronously);

        public override void Answer(ReadOnlySequence<byte>? result)
        {
            try
            {
                Reply.TrySetResult(result is { } json ? Read<R>(json) : default!);
            }
            catch (JsonException e)
            {
                Fail(new(-32700, L.F("CannotParseResponseTo", method, e.Message)));
            }
        }

        public override void Fail(RpcException error) => Reply.TrySetException(error);
    }

    private readonly Settings _settings = settings ?? Settings.Default;
    // A page that falls behind loses old events rather than growing without bound.
    private readonly Channel<KernelSignal> _signals = Channel.CreateBounded<KernelSignal>(new BoundedChannelOptions(4096) { FullMode = BoundedChannelFullMode.DropOldest });
    private readonly Lock _lock = new();
    private readonly SortedDictionary<int, Pending> _pending = [];
    private readonly SemaphoreSlim _sending = new(1, 1);
    private CancellationTokenSource? _running;
    private sealed class Session(IMessageChannel channel, CancellationTokenSource end)
    {
        public IMessageChannel Channel { get; } = channel;
        public CancellationTokenSource End { get; } = end;
        public TaskCompletionSource Closed { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);
    }
    private Session? _session;
    private int _next = 1;
    private IReadOnlySet<EventKind> _kinds = new HashSet<EventKind>();
    // The subscription not answered yet, and the kinds this kernel has refused: an older one
    // refuses a whole subscription for one kind it does not know.
    private int _subscribing;
    private readonly HashSet<string> _refused = [];
    private ConnectionStatus _status = new ConnectionStatus.Stopped();

    public IAsyncEnumerable<KernelSignal> Signals => _signals.Reader.ReadAllAsync();

    public void Start()
    {
        lock (_lock)
        {
            if (_running is not null) return;
            _running = new CancellationTokenSource();
            _ = Run(_running.Token);
        }
    }

    public void Stop()
    {
        lock (_lock)
        {
            _running?.Cancel();
            _running = null;
        }
        SetStatus(new ConnectionStatus.Stopped());
        FailAll(sentOnly: false, L.Get("ConnectionClosed"));
    }

    public void Subscribe(IReadOnlySet<EventKind> kinds)
    {
        lock (_lock)
        {
            if (_kinds.SetEquals(kinds)) return;
            _kinds = kinds;
            if (!_status.IsOpen) return;
        }
        SendSubscription();
    }

    public async Task<R> Call<P, R>(RpcMethod<P, R> method, P parameters, TimeSpan? timeout = null, CancellationToken cancel = default)
    {
        Pending<R> pending;
        int id;
        lock (_lock)
        {
            id = _next++;
            _pending[id] = pending = new(method.Name, Request(id, method.Name, parameters));
        }
        Flush();
        try
        {
            return await pending.Reply.Task.WaitAsync(timeout ?? _settings.Timeout, cancel).ConfigureAwait(false);
        }
        catch (TimeoutException)
        {
            throw new RpcException(ErrorCode.Timeout, L.F("RequestTimeout", method.Name));
        }
        finally
        {
            lock (_lock) _pending.Remove(id);
        }
    }

    public async Task<R> CallFile<P, R>(RpcMethod<P, R> method, P parameters, FileStream file)
    {
        if (!OperatingSystem.IsWindows() || transport is not PipeTransport ||
            !(ReferenceEquals(method, Methods.TailscaleFileTake) && file.CanWrite || ReferenceEquals(method, Methods.TailscaleFileSend) && file.CanRead) ||
            file.IsAsync || !file.CanSeek)
            throw new RpcException(ErrorCode.Unsupported, L.Get("TaildropUpdate"));

        // A numeric handle belongs to this process, on this connection only. Never queue
        // it for reconnection. Once submitted, keep it live through the reply or pipe
        // closure, even for a slow copy. Cancellation of a transfer is a separate RPC.
        var handle = file.SafeFileHandle;
        bool held = false;
        try
        {
            handle.DangerousAddRef(ref held);
            return await Pass(method, parameters, (ulong)handle.DangerousGetHandle()).ConfigureAwait(false);
        }
        finally
        {
            if (held) handle.DangerousRelease();
        }
    }

    private async Task<R> Pass<P, R>(RpcMethod<P, R> method, P parameters, ulong handle)
    {
        Session session;
        lock (_lock) session = _session ?? throw new RpcException(ErrorCode.Disconnected, ConnectionStatus.Absent);
        if (!await _sending.WaitAsync(_settings.Timeout).ConfigureAwait(false))
            throw new RpcException(ErrorCode.Timeout, L.F("RequestTimeout", method.Name));
        int id = 0;
        using var deadline = new CancellationTokenSource(parameters is TaildropTake ? _settings.TakeTimeout : _settings.SendTimeout);
        try
        {
            Pending<R> pending;
            try
            {
                lock (_lock)
                {
                    if (_session != session || !_status.IsOpen || _running is null || session.End.IsCancellationRequested)
                        throw new RpcException(ErrorCode.Disconnected, ConnectionStatus.Absent);
                    id = _next++;
                    pending = new(method.Name, Request(id, method.Name, parameters, handle)) { Sent = true };
                    _pending[id] = pending;
                }
                await session.Channel.Send(pending.Frame, deadline.Token).ConfigureAwait(false);
            }
            finally { _sending.Release(); }
            return await pending.Reply.Task.WaitAsync(deadline.Token).ConfigureAwait(false);
        }
        catch (Exception e) when (id != 0 && e is IOException or ObjectDisposedException or OperationCanceledException or RpcException { Code: ErrorCode.Disconnected })
        {
            // A canceled write can already be on the wire. Wait for this particular
            // pipe to close before its peer could see a reused handle number.
            lock (_lock)
            {
                if (_session == session) session.End.Cancel();
            }
            await session.Closed.Task.ConfigureAwait(false);
            if (deadline.IsCancellationRequested)
                throw new RpcException(ErrorCode.Timeout, L.F("RequestTimeout", method.Name));
            throw new RpcException(ErrorCode.Disconnected, L.Get("LostConnectionToCore"));
        }
        finally
        {
            if (id != 0) lock (_lock) _pending.Remove(id);
        }
    }

    private static T Read<T>(ReadOnlySequence<byte> json)
    {
        var reader = new Utf8JsonReader(json);
        return JsonSerializer.Deserialize<T>(ref reader, Wire.Options)!;
    }

    private static RpcException Refusal(JsonElement error) => new(
        error.TryGetProperty("code", out var code) ? code.GetInt32() : -32603,
        error.TryGetProperty("message", out var text) ? text.GetString() ?? "" : "",
        error.TryGetProperty("reason_code", out var reason) ? reason.Deserialize<ReasonCode?>(Wire.Options) : null,
        error.TryGetProperty("params", out var args) ? args.Deserialize<Dictionary<string, JsonElement>>(Wire.Options) : null,
        error.TryGetProperty("data", out var data) ? data : null);

    internal static byte[] Request<P>(int id, string method, P parameters, ulong? handle = null)
    {
        var bytes = new ArrayBufferWriter<byte>();
        using (var json = new Utf8JsonWriter(bytes, new() { Encoder = Wire.Options.Encoder }))
        {
            json.WriteStartObject();
            json.WriteString("jsonrpc", "2.0");
            json.WriteNumber("id", id);
            json.WriteString("method", method);
            if (handle is { } value) json.WriteNumber("file_handle", value);
            json.WritePropertyName("params");
            JsonSerializer.Serialize(json, parameters, Wire.Options);
            json.WriteEndObject();
        }
        return bytes.WrittenSpan.ToArray();
    }

    private async Task Run(CancellationToken cancel)
    {
        int attempts = 0;
        while (!cancel.IsCancellationRequested)
        {
            SetStatus(new ConnectionStatus.Connecting());
            string reason = L.Get("ConnectionLost");
            using var end = CancellationTokenSource.CreateLinkedTokenSource(cancel);
            Session? current = null;
            try
            {
                await using var channel = await transport.Open(cancel).ConfigureAwait(false);
                attempts = 0;
                lock (_lock)
                {
                    _session = current = new(channel, end);
                    _refused.Clear();
                }
                SetStatus(new ConnectionStatus.Open());
                SendSubscription();
                Flush();
                _signals.Writer.TryWrite(new KernelSignal.Opened());
                while (await channel.Receive(Dispatch, end.Token).ConfigureAwait(false));
            }
            catch (OperationCanceledException) when (cancel.IsCancellationRequested)
            {
                return;
            }
            catch (Exception e)
            {
                reason = e.Message;
            }
            finally
            {
                // The await using above has closed the pipe, including on Stop.
                lock (_lock)
                {
                    if (_session == current) _session = null;
                }
                current?.Closed.TrySetResult();
            }
            // Requests already on the wire will never be answered by this connection.
            FailAll(sentOnly: true, L.Get("LostConnectionToCore"));
            SetStatus(new ConnectionStatus.Retrying(reason));
            double wait = Math.Min(_settings.RetryMax.TotalMilliseconds, _settings.RetryMin.TotalMilliseconds * Math.Pow(2, Math.Min(attempts++, 10)));
            try
            {
                await Task.Delay(TimeSpan.FromMilliseconds(wait * (0.75 + Random.Shared.NextDouble() / 2)), cancel).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                return;
            }
        }
    }

    private void SetStatus(ConnectionStatus status)
    {
        lock (_lock)
        {
            if (_status == status) return;
            _status = status;
        }
        _signals.Writer.TryWrite(new KernelSignal.Status(status));
    }

    private void SendSubscription()
    {
        // An empty list means "everything but traffic and logs" to the daemon, so the list
        // is always explicit.
        byte[] frame;
        lock (_lock)
        {
            _subscribing = _next++;
            frame = Request(_subscribing, Methods.EventsSubscribe.Name, new Subscribe { Kinds = [.. _kinds.Where(k => !_refused.Contains(k.Name())).Order()] });
        }
        _ = Send(frame, null);
    }

    private void Flush()
    {
        List<(int, Pending)> ready = [];
        lock (_lock)
        {
            if (!_status.IsOpen || _session is null) return;
            foreach (var (id, p) in _pending)
            {
                if (p.Sent) continue;
                p.Sent = true;
                ready.Add((id, p));
            }
        }
        foreach (var (id, p) in ready) _ = Send(p.Frame, id);
    }

    /// <summary>Sends frames one after another, in the order they were queued.</summary>
    private async Task Send(byte[] frame, int? id)
    {
        IMessageChannel? channel;
        lock (_lock) channel = _session?.Channel;
        if (channel is null) return;
        await _sending.WaitAsync().ConfigureAwait(false);
        try
        {
            await channel.Send(frame, CancellationToken.None).ConfigureAwait(false);
        }
        catch (Exception e) when (e is IOException or ObjectDisposedException)
        {
            if (id is { } request) Fail(request, L.Get("LostConnectionToCore"));
        }
        finally
        {
            _sending.Release();
        }
    }

    private void Fail(int id, string message)
    {
        Pending? pending;
        lock (_lock) _pending.Remove(id, out pending);
        pending?.Fail(new(ErrorCode.Disconnected, message));
    }

    private void FailAll(bool sentOnly, string message)
    {
        List<int> ids;
        lock (_lock) ids = [.. _pending.Where(p => !sentOnly || p.Value.Sent).Select(p => p.Key)];
        foreach (int id in ids) Fail(id, message);
    }

    /// <summary>The kind a kernel says it does not know: "unknown variant `agent_changes`, expected …".</summary>
    [GeneratedRegex("unknown variant `([^`]+)`")]
    private static partial Regex Unknown { get; }

    /// <summary>Asks again without a kind that was refused.</summary>
    private void Subscribed(RpcException? refused)
    {
        if (refused is null || Unknown.Match(refused.Message) is not { Success: true } found) return;
        lock (_lock)
        {
            if (!_refused.Add(found.Groups[1].Value)) return;
        }
        SendSubscription();
    }

    private void Dispatch(ReadOnlySequence<byte> message)
    {
        int? id = null;
        bool told = false;
        ReadOnlySequence<byte>? args = null, result = null, error = null;
        try
        {
            // Where each part is; what it says is read by who asked for it.
            var reader = new Utf8JsonReader(message);
            if (!reader.Read() || reader.TokenType != JsonTokenType.StartObject) return;
            while (reader.Read() && reader.TokenType == JsonTokenType.PropertyName)
            {
                var name = reader.ValueTextEquals("id"u8) ? Part.Id : reader.ValueTextEquals("method"u8) ? Part.Method : reader.ValueTextEquals("params"u8) ? Part.Params
                    : reader.ValueTextEquals("result"u8) ? Part.Result : reader.ValueTextEquals("error"u8) ? Part.Error : Part.Other;
                reader.Read();
                long start = reader.TokenStartIndex;
                if (name == Part.Id && reader.TokenType == JsonTokenType.Number && reader.TryGetInt32(out int number)) id = number;
                if (name == Part.Method) told = reader.TokenType == JsonTokenType.String && reader.ValueTextEquals("events.notification"u8);
                bool some = reader.TokenType == JsonTokenType.StartObject;
                reader.Skip();
                var part = message.Slice(start, reader.BytesConsumed - start);
                if (name == Part.Params) args = part;
                if (name == Part.Result) result = part;
                if (name == Part.Error && some) error = part;
            }
            if (told)
            {
                // An event this version cannot read is passed over; the pages read their state again anyway.
                if (args is { } update) _signals.Writer.TryWrite(new KernelSignal.Update(Read<Update>(update)));
                return;
            }
        }
        catch (JsonException)
        {
            return;
        }
        if (id is not { } answered) return;
        Pending? pending;
        bool subscription;
        lock (_lock)
        {
            subscription = answered == _subscribing;
            _pending.Remove(answered, out pending);
        }
        var refused = error is { } why ? Refusal(Read<JsonElement>(why)) : null;
        if (subscription) Subscribed(refused);
        if (refused is not null) pending?.Fail(refused);
        else pending?.Answer(result);
    }

    private enum Part { Other, Id, Method, Params, Result, Error }
}
