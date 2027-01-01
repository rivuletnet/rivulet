using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// The kernel's log: what it kept, then each line as it comes. Paused, the list stays as it
/// was while new lines are counted behind it.
/// </summary>
public sealed class LogsModel(KernelStore store)
{
    private const string Feed = "logs";
    /// <summary>The most lines kept here, and the most asked for at once.</summary>
    public const int Most = 5000, Page = 1000;
    /// <summary>Lines can come by the hundred a second; the list is drawn again this often at most.</summary>
    private static readonly TimeSpan Pace = TimeSpan.FromMilliseconds(200);

    public static readonly IReadOnlyList<LogKind> AllKinds = Enum.GetValues<LogKind>();

    private readonly List<(LogEntry Entry, LogEvent Event)> _lines = [];
    private readonly HashSet<string> _open = [];
    private IReadOnlyList<(LogEntry Entry, LogEvent Event)>? _frozen;
    private int _read;
    private bool _due;
    /// <summary>The kernel process, by when it started, that the lines come from: it numbers them from 1.</summary>
    private ulong? _process;

    public event Action? Changed;

    public bool Loaded { get; private set; }
    public string Search { get; set; } = "";
    /// <summary>Shows lines at least this severe.</summary>
    public LogLevel Least { get; set; } = LogLevel.Trace;
    public HashSet<LogKind> Kinds { get; } = [.. AllKinds];
    /// <summary>The lines as the kernel wrote them.</summary>
    public bool Raw { get; set; }
    /// <summary>How detailed the kernel's own record is.</summary>
    public LogLevel Kept { get; private set; } = LogLevel.Info;
    /// <summary>Lines that came since the list was paused.</summary>
    public int Arrived { get; private set; }

    public bool Paused
    {
        get => _frozen is not null;
        set
        {
            if (Paused == value) return;
            _frozen = value ? [.. _lines] : null;
            Arrived = 0;
            Changed?.Invoke();
        }
    }

    public void Open()
    {
        store.Reopened += Load;
        store.Received += Hear;
        store.Want(Feed, EventKind.Log);
        Load();
    }

    public void Close()
    {
        store.Reopened -= Load;
        store.Received -= Hear;
        store.Want(Feed);
        _read++;
    }

    private async void Load()
    {
        int read = ++_read;
        Follow(store.Info?.StartedAtMs);
        var entries = new List<LogEntry>();
        while (entries.Count < Most)
        {
            if (await store.Try(Methods.LogsRead, new LogQuery { Limit = Page, BeforeSeq = entries.Count > 0 ? entries[0].Seq : null }) is not { } list) break;
            if (read != _read) return;
            Kept = list.Level;
            entries.InsertRange(0, list.Entries.OrderBy(e => e.Seq));
            Loaded = true;
            if (list.Entries.Count < Page) break;
        }
        if (read != _read || !Loaded) return;
        // What events told while the pages were read may be newer than the pages.
        ulong last = entries.Count > 0 ? entries[^1].Seq : 0;
        var told = _lines.Where(l => l.Entry.Seq > last).ToList();
        _lines.Clear();
        _lines.AddRange(entries.Select(e => (e, LogEvent.Of(e))));
        _lines.AddRange(told);
        Changed?.Invoke();
    }

    /// <summary>Another process counts its lines from 1 again: those of the last one would hide them.</summary>
    private void Follow(ulong? process)
    {
        if (process is null || process == _process) return;
        if (_process is not null)
        {
            _lines.Clear();
            _open.Clear();
        }
        _process = process;
    }

    private void Hear(Notice notice)
    {
        if (notice is not Notice.Log { Data: var entry }) return;
        if (_lines.Count > 0 && entry.Seq <= _lines[^1].Entry.Seq) return;
        _lines.Add((entry, LogEvent.Of(entry)));
        Trim();
        if (Paused) Arrived++;
        Tell();
    }

    /// <summary>The user reads lines further back: those are kept longer, up to as many again.</summary>
    public bool Reading
    {
        private get;
        set
        {
            field = value;
            Trim();
        }
    }

    private void Trim()
    {
        int most = Reading ? 2 * Most : Most;
        if (_lines.Count > most) _lines.RemoveRange(0, _lines.Count - most);
    }

    private async void Tell()
    {
        if (_due) return;
        _due = true;
        await Task.Delay(Pace);
        _due = false;
        Changed?.Invoke();
    }

    public bool Filtered => Least != LogLevel.Trace || Kinds.Count != AllKinds.Count;

    /// <summary>Whether the search or the filter may leave lines out.</summary>
    public bool Narrowed => Filtered || Search.Length > 0;

    /// <summary>What the filter keeps: `只看错误 · 2 类`; null when it keeps all.</summary>
    public string? Filter => Filtered ? Words.Join(
        Least switch { LogLevel.Error => L.Get("ErrorsOnly"), LogLevel.Warn => L.Get("ErrorsAndWarnings"), _ => null },
        Kinds.Count == 1 ? LogEvent.Title(Kinds.First()) : Kinds.Count != AllKinds.Count ? L.Count("Category", Kinds.Count) : null) : null;

    private bool Matches((LogEntry Entry, LogEvent Event) l) => LogLines.Reaches(l.Entry.Level, Least) && Kinds.Contains(l.Event.Kind)
        && (Search.Length == 0 || l.Event.Text.Contains(Search, StringComparison.CurrentCultureIgnoreCase) || l.Entry.Message.Contains(Search, StringComparison.OrdinalIgnoreCase));

    /// <summary>The rows that match, oldest first.</summary>
    public IReadOnlyList<LogRow> Rows
    {
        get
        {
            var lines = (_frozen ?? _lines).Where(Matches).Select(l => (l.Entry, Raw ? l.Event : l.Event.Named(store.NetworkName)));
            var rows = LogLines.Rows(lines, Clock.Now, Raw);
            return _open.Count == 0 || Raw ? rows : [.. rows.Select(r => _open.Contains(r.Key) ? r with { Open = true } : r)];
        }
    }

    /// <summary>Shows or hides a row's details.</summary>
    public void Turn(LogRow row)
    {
        if (row.Day is not null || Raw) return;
        if (!_open.Remove(row.Key)) _open.Add(row.Key);
        Changed?.Invoke();
    }

    /// <summary>Sets how detailed the kernel's own record is from now on.</summary>
    public Task Keep(LogLevel level) => store.Perform(L.Get("CouldNotChangeLogLevel"), async () =>
    {
        Kept = (await store.Connection.Call(Methods.LogsSetLevel, new SetLogLevel { Level = level })).Level;
        Changed?.Invoke();
    });
}
