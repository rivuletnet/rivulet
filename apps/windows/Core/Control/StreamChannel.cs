using System.Buffers;
using System.IO.Pipelines;

namespace Rivulet.Control;

/// <summary>Newline-delimited messages over a byte stream, as the kernel's local channel frames them.</summary>
public sealed class StreamChannel(Stream stream) : IMessageChannel
{
    /// <summary>The kernel sends at most 1 MiB; anything far beyond is not a kernel.</summary>
    private const long Limit = 16 << 20;
    private readonly PipeReader _reader = PipeReader.Create(stream, new(leaveOpen: true, bufferSize: 64 << 10));

    public async ValueTask<bool> Receive(Action<ReadOnlySequence<byte>> read, CancellationToken cancel)
    {
        while (true)
        {
            var result = await _reader.ReadAsync(cancel);
            var buffer = result.Buffer;
            if (buffer.PositionOf((byte)'\n') is { } end)
            {
                read(buffer.Slice(0, end));
                _reader.AdvanceTo(buffer.GetPosition(1, end));
                return true;
            }
            if (buffer.Length > Limit) throw new IOException("the message has no end");
            _reader.AdvanceTo(buffer.Start, buffer.End);
            if (result.IsCompleted) return false;
        }
    }

    public async ValueTask Send(ReadOnlyMemory<byte> message, CancellationToken cancel)
    {
        byte[] frame = new byte[message.Length + 1];
        message.CopyTo(frame);
        frame[^1] = (byte)'\n';
        await stream.WriteAsync(frame, cancel);
        await stream.FlushAsync(cancel);
    }

    public async ValueTask DisposeAsync()
    {
        await stream.DisposeAsync();
        await _reader.CompleteAsync();
    }
}
