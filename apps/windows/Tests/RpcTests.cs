using System.IO.Pipelines;
using System.Text;
using System.Text.Json;
using Rivulet.Control;

namespace Rivulet.Tests;

/// <summary>The JSON-RPC client over streams in memory, against a daemon the test plays.</summary>
public class RpcTests
{
    private sealed class Daemon : IKernelTransport
    {
        private readonly System.Threading.Channels.Channel<(StreamReader, Stream)> _connections = System.Threading.Channels.Channel.CreateUnbounded<(StreamReader, Stream)>();

        public Task<IMessageChannel> Open(CancellationToken cancel)
        {
            Pipe up = new(), down = new();
            _connections.Writer.TryWrite((new StreamReader(up.Reader.AsStream()), down.Writer.AsStream()));
            return Task.FromResult<IMessageChannel>(new StreamChannel(new Duplex(down.Reader.AsStream(), up.Writer.AsStream())));
        }

        public async Task<(StreamReader In, Stream Out)> Accept() => await _connections.Reader.ReadAsync().AsTask().WaitAsync(TimeSpan.FromSeconds(5));
    }

    private sealed class Duplex(Stream input, Stream output) : Stream
    {
        public override bool CanRead => true;
        public override bool CanSeek => false;
        public override bool CanWrite => true;
        public override long Length => throw new NotSupportedException();
        public override long Position { get => throw new NotSupportedException(); set => throw new NotSupportedException(); }
        public override void Flush() => output.Flush();
        public override Task FlushAsync(CancellationToken cancel) => output.FlushAsync(cancel);
        public override int Read(byte[] buffer, int offset, int count) => input.Read(buffer, offset, count);
        public override ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancel = default) => input.ReadAsync(buffer, cancel);
        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();
        public override void Write(byte[] buffer, int offset, int count) => output.Write(buffer, offset, count);
        public override ValueTask WriteAsync(ReadOnlyMemory<byte> buffer, CancellationToken cancel = default) => output.WriteAsync(buffer, cancel);
        protected override void Dispose(bool disposing)
        {
            input.Dispose();
            output.Dispose();
        }
    }

    private static readonly RpcConnection.Settings Fast = new(TimeSpan.FromSeconds(5), TimeSpan.FromMilliseconds(5), TimeSpan.FromMilliseconds(20));

    private static async Task<JsonElement> Read(StreamReader reader, string method)
    {
        while (await reader.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(5)) is { } line)
        {
            var message = JsonDocument.Parse(line).RootElement;
            if (message.GetProperty("method").GetString() == method) return message;
        }
        throw new EndOfStreamException();
    }

    private static Task Say(Stream stream, string line) => stream.WriteAsync(Encoding.UTF8.GetBytes(line + "\n")).AsTask();

    [Fact]
    public async Task CallsWaitForTheConnectionAndGetTheirAnswer()
    {
        var daemon = new Daemon();
        var kernel = new RpcConnection(daemon, Fast);
        var mode = kernel.Call(Methods.StandbyGet);
        kernel.Subscribe(new HashSet<EventKind> { EventKind.ModeChanged });
        kernel.Start();
        var (input, output) = await daemon.Accept();
        Assert.Equal(["mode_changed"], (await Read(input, "events.subscribe")).GetProperty("params").GetProperty("kinds").EnumerateArray().Select(k => k.GetString()));
        int id = (await Read(input, "standby.get")).GetProperty("id").GetInt32();
        // In two pieces, as a pipe may deliver it.
        await output.WriteAsync(Encoding.UTF8.GetBytes($$"""{"jsonrpc":"2.0","id":{{id}},"res"""));
        await Say(output, """ult":{"standby":true}}""");
        Assert.True((await mode).StandbyValue);
        kernel.Stop();
    }

    /// <summary>What waits for the network is answered when it is done, after what was asked later.</summary>
    [Fact]
    public async Task AnswersFindTheirRequestsInAnyOrder()
    {
        var daemon = new Daemon();
        var kernel = new RpcConnection(daemon, Fast);
        kernel.Start();
        var (input, output) = await daemon.Accept();
        string[] sites = ["one.example", "two.example"];
        var calls = sites.Select(site => kernel.Call(Methods.InsightIcon, new InsightIconQuery { Service = site })).ToArray();
        List<JsonElement> asked = [await Read(input, "insight.icon"), await Read(input, "insight.icon")];
        asked.Reverse();
        foreach (var request in asked)
        {
            string? site = request.GetProperty("params").GetProperty("service").GetString();
            await Say(output, $$$"""{"jsonrpc":"2.0","id":{{{request.GetProperty("id").GetInt32()}}},"result":{"domain":"{{{site}}}"}}""");
        }
        Assert.Equal(sites, (await Task.WhenAll(calls)).Select(icon => icon.Domain));
        kernel.Stop();
    }

    /// <summary>It lies in several pieces of the channel's, cut anywhere, and its number may come last.</summary>
    [Fact]
    public async Task ALongAnswerIsReadWhole()
    {
        var daemon = new Daemon();
        var kernel = new RpcConnection(daemon, Fast);
        kernel.Start();
        var (input, output) = await daemon.Accept();
        string[] names = [.. Enumerable.Range(0, 30_000).Select(i => $"节点 {i}")];
        var call = kernel.Call(Methods.InsightIcon, new InsightIconQuery { Service = "a.example" });
        int id = (await Read(input, "insight.icon")).GetProperty("id").GetInt32();
        var said = Say(output, $$"""{"result":{"extra":{{JsonSerializer.Serialize(names, Wire.Options)}},"domain":"{{string.Concat(names)}}"},"jsonrpc":"2.0","id":{{id}}}""");
        Assert.Equal(string.Concat(names), (await call).Domain);
        await said;
        kernel.Stop();
    }

    [Fact]
    public async Task AnErrorKeepsItsReason()
    {
        var daemon = new Daemon();
        var kernel = new RpcConnection(daemon, Fast);
        kernel.Start();
        var call = kernel.Call(Methods.ModeSet, new Mode { ModeValue = "no" });
        var (input, output) = await daemon.Accept();
        int id = (await Read(input, "mode.set")).GetProperty("id").GetInt32();
        await Say(output, $$"""{"jsonrpc":"2.0","id":{{id}},"error":""" + """{"code":-32003,"message":"no such mode","reason_code":"download.tls","params":{}}}""");
        var error = await Assert.ThrowsAsync<RpcException>(() => call);
        Assert.Equal(ErrorCode.NotFound, error.Code);
        Assert.Equal(TextTable.Reason["download.tls"], ReasonText.Of(error));
        kernel.Stop();
    }

    [Fact]
    public async Task ADroppedConnectionFailsWhatWasSentAndComesBack()
    {
        var daemon = new Daemon();
        var kernel = new RpcConnection(daemon, Fast);
        kernel.Subscribe(new HashSet<EventKind> { EventKind.Log });
        kernel.Start();
        var (input, output) = await daemon.Accept();
        var call = kernel.Call(Methods.StateGet);
        await Read(input, "state.get");
        output.Dispose();
        Assert.Equal(ErrorCode.Disconnected, (await Assert.ThrowsAsync<RpcException>(() => call)).Code);
        (input, output) = await daemon.Accept();
        await Read(input, "events.subscribe");
        await Say(output, """{"jsonrpc":"2.0","method":"events.notification","params":{"lost":4}}""");
        await foreach (var signal in kernel.Signals)
            if (signal is KernelSignal.Update { Value: Update.Lost { LostValue: 4 } }) break;
        kernel.Stop();
    }

    [Fact]
    public async Task AKindAnOlderKernelRefusesIsLeftOut()
    {
        var daemon = new Daemon();
        var kernel = new RpcConnection(daemon, Fast);
        kernel.Subscribe(new HashSet<EventKind> { EventKind.ModeChanged, EventKind.AgentChanges });
        kernel.Start();
        for (int connection = 0; connection < 2; connection++)
        {
            var (input, output) = await daemon.Accept();
            var asked = await Read(input, "events.subscribe");
            // The next kernel may know it.
            Assert.Equal(["mode_changed", "agent_changes"], Kinds(asked).OrderByDescending(k => k));
            await Say(output, $$"""{"jsonrpc":"2.0","id":{{asked.GetProperty("id").GetInt32()}},"error":""" + """{"code":-32602,"message":"unknown variant `agent_changes`, expected one of `flow_opened`, `flow_closed`"}}""");
            Assert.Equal(["mode_changed"], Kinds(await Read(input, "events.subscribe")));
            output.Dispose();
        }
        kernel.Stop();

        static IEnumerable<string?> Kinds(JsonElement request) => request.GetProperty("params").GetProperty("kinds").EnumerateArray().Select(k => k.GetString());
    }

    [Fact]
    public async Task TooLargePagesAreAskedInHalves()
    {
        var kernel = new Paging();
        var list = await kernel.Flows(new FlowPage { Limit = 1000 }, step: 400);
        Assert.Equal(700, list.Flows.Count);
        Assert.Equal(700UL, list.Total);
        Assert.Contains(200U, kernel.Asked);
    }

    /// <summary>700 flows, no more than 250 to a message.</summary>
    private sealed class Paging : IKernelConnection
    {
        public readonly List<uint> Asked = [];
        public IAsyncEnumerable<KernelSignal> Signals => throw new NotSupportedException();
        public void Start() { }
        public void Stop() { }
        public void Subscribe(IReadOnlySet<EventKind> kinds) { }

        public Task<R> Call<P, R>(RpcMethod<P, R> method, P parameters, TimeSpan? timeout = null, CancellationToken cancel = default)
        {
            var page = (FlowPage)(object)parameters!;
            Asked.Add(page.Limit);
            if (page.Limit > 250) throw new RpcException(ErrorCode.MessageTooLarge, "too large");
            var flows = Enumerable.Range((int)page.Offset, Math.Max(0, Math.Min((int)page.Limit, 700 - (int)page.Offset))).Select(i => new Flow
            {
                Id = (ulong)i, Generation = 1, Inbound = "tun", Network = Network.Tcp, Source = "a", Destination = "b", Route = new() { Outbound = "o", Reason = "final" },
            });
            return Task.FromResult((R)(object)new FlowList { Flows = [.. flows], Total = 700 });
        }
    }
}
