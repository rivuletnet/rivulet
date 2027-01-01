using Rivulet.Control;

namespace Rivulet;

public sealed partial class SampleKernel
{
    public const string Drop = "taildrop";
    private readonly List<TaildropFile> _inbox = [];
    private readonly Dictionary<(string, string), TaildropSending> _sending = [];

    private void FillInbox()
    {
        foreach (var name in new[] { "Notes.txt", "Itinerary.csv" })
            _inbox.Add(new() { Name = "ts", Filename = name, Size = 8, ReceivedMs = RecordedAtMs - 90_000 });
        _answers["tailscale.status"]![0]!["taildrop"]!["waiting"] = _inbox.Count;
    }

    private TaildropFile Take(string? name, string filename)
    {
        var file = _inbox.FirstOrDefault(f => f.Name == name && f.Filename == filename) ?? throw new RpcException(ErrorCode.NotFound, filename);
        _inbox.Remove(file);
        _answers["tailscale.status"]![0]!["taildrop"]!["waiting"] = _inbox.Count;
        return file;
    }

    public async Task<R> CallFile<P, R>(RpcMethod<P, R> method, P parameters, FileStream file)
    {
        await Task.Yield();
        lock (_lock)
        {
            if (parameters is TaildropTake take)
            {
                file.Write("Rivulet\n"u8);
                return (R)(object)new TaildropTaken { Size = Take(take.Name, take.Filename).Size };
            }
            if (parameters is TaildropSend { Id: { } id, Name: { } endpoint } send)
            {
                var peer = _answers["tailscale.status"]![0]!["peers"]!.AsArray().First(p => FieldText.Text(p!["id"]) == send.Target);
                var transfer = new TaildropSending { Name = endpoint, Target = FieldText.Text(peer!["name"]), Id = id, Size = (ulong)file.Length, Sent = 0, State = TaildropSendState.Sending, Filename = send.Filename };
                _sending[(endpoint, id)] = transfer;
                Report(transfer);
                if (_live) _ = Advance(transfer);
                return (R)(object)new TaildropSendStarted { Id = id };
            }
            throw new RpcException(ErrorCode.Unsupported, method.Name);
        }
    }

    private void Report(TaildropSending transfer) => Push(new Notice.TaildropSending { Generation = Generation, Data = transfer });

    private async Task Advance(TaildropSending transfer)
    {
        for (ulong i = 1; i <= 10; i++)
        {
            await Task.Delay(500);
            lock (_lock)
            {
                var key = (transfer.Name, transfer.Id);
                if (!_sending.ContainsKey(key)) return;
                transfer = transfer with { Sent = transfer.Size * i / 10, State = i == 10 ? TaildropSendState.Done : TaildropSendState.Sending };
                if (i == 10) _sending.Remove(key); else _sending[key] = transfer;
                Report(transfer);
            }
        }
    }
}
