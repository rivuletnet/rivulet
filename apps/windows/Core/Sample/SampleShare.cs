using System.Text;
using Rivulet.Control;

namespace Rivulet;

/// <summary>Sharing that is only made up: two devices are near, whoever is asked accepts after a while, and what is sealed is only written differently.</summary>
/// <param name="live">Whether the devices do anything by themselves.</param>
public sealed class SampleShare(bool live = true) : IShare
{
    public const string Passphrase = "k7qm-4xwp-9dhr";
    public static readonly NearbyDevice Phone = new("p", "iPhone", LinkPlatform.Ios), Laptop = new("m", "书房的 Mac", LinkPlatform.Macos);

    private Line? _line;

    /// <summary>Whether the program can be started at all.</summary>
    public bool Works { get; set; } = true;
    /// <summary>What was said to the program that runs now; null while none does.</summary>
    public IReadOnlyList<string>? Said => _line?.Said;
    public int Joined { get; private set; }

    public Task<SealedShare> Seal(string name, string text) => Works
        ? Task.FromResult(new SealedShare { Passphrase = Passphrase, Text = $"{ShareText.Mark}{Convert.ToBase64String(Encoding.UTF8.GetBytes($"{name}\0{text}"))}." })
        : throw ShareFailure.NoProgram;

    public Task<OpenedShare> Open(string text, string passphrase)
    {
        static string Letters(string s) => string.Concat(s.Where(char.IsAsciiLetterOrDigit)).ToLowerInvariant();
        string rest = text[(text.IndexOf(ShareText.Mark, StringComparison.Ordinal) + ShareText.Mark.Length)..];
        if (rest.IndexOf('.') is not (> 0 and var end)) throw ShareFailure.Unopened("""{"error":{"data":{"unopened":"incomplete"}}}""");
        if (Letters(passphrase) != Letters(Passphrase)) throw ShareFailure.Unopened("""{"error":{"data":{"unopened":"passphrase"}}}""");
        string[] parts = Encoding.UTF8.GetString(Convert.FromBase64String(rest[..end])).Split('\0', 2);
        return Task.FromResult(new OpenedShare { Name = parts[0], Text = parts[1] });
    }

    public INearby Join(Action<NearbyEvent> hear)
    {
        if (!Works) throw ShareFailure.NoProgram;
        Joined++;
        return _line = new(this, hear);
    }

    /// <summary>Has the program say something.</summary>
    public void Tell(NearbyEvent e) => _line?.Hear(e);

    private sealed class Line(SampleShare share, Action<NearbyEvent> hear) : INearby
    {
        public List<string> Said { get; } = [];

        public void Hear(NearbyEvent e)
        {
            if (share._line == this) hear(e);
        }

        private int _turn;

        public async void Say(string command)
        {
            Said.Add(command);
            if (!share.Live) return;
            int turn = ++_turn;
            if (command == NearbyCommand.Look(true))
            {
                await Task.Delay(900);
                Hear(new NearbyEvent.Devices([Phone, Laptop]));
            }
            else if (command.StartsWith("""{"do":"send""", StringComparison.Ordinal))
            {
                await Task.Delay(400);
                if (turn == _turn) Hear(new NearbyEvent.Waiting("4821"));
                await Task.Delay(6000);
                if (turn == _turn) Hear(new NearbyEvent.Sent());
            }
        }

        public void Dispose()
        {
            if (share._line == this) share._line = null;
        }
    }

    private bool Live => live;
}
