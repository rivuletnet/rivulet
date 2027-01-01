using System.Buffers;
using System.Text;
using System.Text.Json;

namespace Rivulet.Control;

/// <summary>A control method with its parameter and result types (generated in <see cref="Methods"/>).</summary>
public sealed record RpcMethod<P, R>(string Name, Level Level);

/// <summary>JSON-RPC error numbers the daemon uses, and the two the app raises itself.</summary>
public static class ErrorCode
{
    public const int InvalidParams = -32602;
    public const int GenerationConflict = -32001;
    public const int InvalidConfig = -32002;
    public const int NotFound = -32003;
    public const int Unsupported = -32004;
    public const int MessageTooLarge = -32005;
    public const int FileChanged = -32006;
    /// <summary>The caller's operation level does not allow the method.</summary>
    public const int Forbidden = -32007;
    /// <summary>A paired device did not answer.</summary>
    public const int Unreachable = -32008;
    /// <summary>Raised locally when no response arrives in time.</summary>
    public const int Timeout = -1;
    /// <summary>Raised locally when the connection closes before the response.</summary>
    public const int Disconnected = -2;
}

/// <summary>An error response from the daemon, or one raised locally on its behalf.</summary>
/// <param name="reason">The stable identifier of why, with its values.</param>
/// <param name="data">What an error of this number carries besides: the places a configuration is wrong at.</param>
public sealed class RpcException(int code, string message, ReasonCode? reason = null, IReadOnlyDictionary<string, JsonElement>? args = null, JsonElement? data = null) : Exception(message)
{
    public int Code => code;
    public ReasonCode? Reason => reason;
    public IReadOnlyDictionary<string, JsonElement>? Params => args;
    public JsonElement? Details => data;
}

public abstract record ConnectionStatus
{
    public sealed record Stopped : ConnectionStatus;
    public sealed record Connecting : ConnectionStatus;
    public sealed record Open : ConnectionStatus;
    /// <summary>Waiting before the next attempt; `Reason` says why the last one ended.</summary>
    public sealed record Retrying(string Reason) : ConnectionStatus;
    /// <summary>The reason when there is simply no kernel.</summary>
    public static readonly string Absent = L.Get("CoreIsNotRunning");

    public bool IsOpen => this is Open;
}

public abstract record KernelSignal
{
    public sealed record Status(ConnectionStatus Value) : KernelSignal;
    /// <summary>A connection opened and the subscription was sent; state read before is stale.</summary>
    public sealed record Opened : KernelSignal;
    public sealed record Update(Rivulet.Control.Update Value) : KernelSignal;
}

/// <summary>
/// How the app reaches the kernel: the pages see calls, events and a status, not the pipe
/// behind them. The sample kernel answers the same interface.
/// </summary>
public interface IKernelConnection
{
    /// <summary>Status changes and events, for a single consumer.</summary>
    IAsyncEnumerable<KernelSignal> Signals { get; }

    /// <summary>Starts connecting, and reconnecting after every drop, until <see cref="Stop"/>.</summary>
    void Start();
    void Stop();

    /// <summary>
    /// Calls a method. Calls made while disconnected wait for the connection, within the
    /// timeout (15 seconds unless given).
    /// </summary>
    Task<R> Call<P, R>(RpcMethod<P, R> method, P parameters, TimeSpan? timeout = null, CancellationToken cancel = default);

    /// <summary>Passes an open, synchronous disk file to the local kernel for a Taildrop request.</summary>
    Task<R> CallFile<P, R>(RpcMethod<P, R> method, P parameters, FileStream file) =>
        throw new RpcException(ErrorCode.Unsupported, L.Get("TaildropUpdate"));

    /// <summary>The event kinds to receive, replacing the previous set; sent again after every reconnect.</summary>
    void Subscribe(IReadOnlySet<EventKind> kinds);
}

public static class KernelConnectionExtensions
{
    public static Task<R> Call<R>(this IKernelConnection kernel, RpcMethod<Empty, R> method, CancellationToken cancel = default) =>
        kernel.Call(method, new Empty(), null, cancel);

    /// <summary>Calls a method about one configuration, for the one in use.</summary>
    public static Task<R> Call<R>(this IKernelConnection kernel, RpcMethod<ProfileQuery, R> method, CancellationToken cancel = default) =>
        kernel.Call(method, new ProfileQuery(), null, cancel);

    /// <summary>
    /// The configuration in effect, or that of a version `config.history` lists for `profile`. It comes in
    /// pages: one of a few thousand nodes does not fit in a message.
    /// </summary>
    public static async Task<ConfigView> Call(this IKernelConnection kernel, RpcMethod<ConfigQuery, ConfigPage> method, ulong? generation = null, string? profile = null, CancellationToken cancel = default)
    {
        var text = new StringBuilder();
        string? revision = null;
        ulong offset = 0;
        while (true)
        {
            var page = await kernel.Call(method, new ConfigQuery { Generation = generation, Offset = offset, Profile = profile }, null, cancel);
            if (offset > 0 && page.Revision != revision)
            {
                // It changed in between.
                (offset, _) = (0, text.Clear());
                continue;
            }
            revision = page.Revision;
            text.Append(page.Text);
            if (page.Next is not { } next) return JsonSerializer.Deserialize<ConfigView>(text.ToString(), Wire.Options)!;
            offset = next;
        }
    }

    /// <summary>
    /// Reads up to `page.Limit` flows in pages, so no one reply outgrows the kernel's message
    /// limit (1 MiB: about 1300 flows of today's size). A page that still does not fit is
    /// asked again at half the size. Newer closed flows push older ones down between pages,
    /// so a flow may come twice; it is kept once.
    /// </summary>
    public static async Task<FlowList> Flows(this IKernelConnection kernel, FlowPage page, uint step = 500, CancellationToken cancel = default)
    {
        var seen = new HashSet<(ulong, ulong, ulong, ulong?, string?, string, string, string?)>();
        var flows = new List<Flow>();
        ulong? total = null;
        ulong offset = page.Offset;
        uint size = Math.Max(step, 1);
        while (flows.Count < page.Limit)
        {
            var next = page with { Offset = offset, Limit = Math.Min(size, page.Limit - (uint)flows.Count) };
            FlowList list;
            try
            {
                list = await kernel.Call(Methods.FlowsList, next, null, cancel);
            }
            catch (RpcException e) when (e.Code == ErrorCode.MessageTooLarge && size > 1)
            {
                size /= 2;
                continue;
            }
            total ??= list.Total;
            foreach (var f in list.Flows)
                if (seen.Add((f.Id, f.Generation, f.StartedMs, f.EndedMs, f.NetworkId, f.Source, f.Destination, f.Domain))) flows.Add(f);
            offset += (ulong)list.Flows.Count;
            if (list.Flows.Count < next.Limit) break;
        }
        return new FlowList { Flows = flows, Total = total ?? 0 };
    }
}

/// <summary>One established connection carrying whole JSON-RPC messages.</summary>
public interface IMessageChannel : IAsyncDisposable
{
    /// <summary>
    /// Hands over the next message; false once the other side closed. Called by one reader. The bytes are
    /// the channel's own and only there until <paramref name="read"/> returns: a list can be a megabyte.
    /// </summary>
    ValueTask<bool> Receive(Action<ReadOnlySequence<byte>> read, CancellationToken cancel);
    /// <summary>Sends one message (without a delimiter).</summary>
    ValueTask Send(ReadOnlyMemory<byte> message, CancellationToken cancel);
}

/// <summary>Opens message channels to a kernel: the transport part of a connection.</summary>
public interface IKernelTransport
{
    Task<IMessageChannel> Open(CancellationToken cancel);
}
