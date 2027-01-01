using System.Globalization;
using System.Text.Json;

namespace Rivulet;

/// <summary>
/// What this app remembers about itself. The kernel's settings are the kernel's. Older and newer
/// versions read each other's file: see <see cref="KeptFields"/>.
/// </summary>
/// <param name="home">The gradient's color until one is chosen, the first of those offered.</param>
public sealed class Preferences(uint home) : IUpdateMemory
{
    public enum Looks { System, Light, Dark }

    public string Language { get; set; } = "system";
    public Looks Look { get; set; }
    /// <summary>The gradient's color, as <c>#rrggbb</c>; the app's own without one.</summary>
    public string? WashColor { get; set; }
    public double WashStrength { get; set; } = WashChoice.Usual;
    /// <summary>Closing the window leaves the app in the notification area.</summary>
    public bool KeepInTray { get; set; } = true;
    /// <summary>The notifications the user turned on or off; the others are as they come.</summary>
    public Dictionary<NoticeTopic, bool> Notices { get; set; } = [];
    /// <summary>The notifications Windows was asked to show at a time.</summary>
    public Dictionary<string, ReminderTime> Reminders { get; set; } = [];
    /// <summary>First use was left or is over, or there never was one.</summary>
    public bool Begun { get; set; }
    /// <summary>The user was told once that the proxy goes on without the app.</summary>
    public bool ToldRunning { get; set; }
    /// <summary>The Tailscale endpoint added here that still waits for its first login.</summary>
    public string? JoiningTailscale { get; set; }
    public bool TaildropSave { get; set; } = true;
    public string? TaildropFolder { get; set; }
    /// <summary>The newer version whose arrival the user saw, the one Windows told of, and the one that was to take this one's place.</summary>
    public string? ToldUpdate { get; set; }
    public string? NotifiedUpdate { get; set; }
    public string? TriedUpdate { get; set; }
    public TrafficRange Range { get; set; }
    public PageKind Page { get; set; }
    public double SidebarWidth { get; set; } = 204;
    public bool SidebarHidden { get; set; }
    public int[]? Window { get; set; }
    public bool Maximized { get; set; }
    public int[]? InsightWindow { get; set; }
    public bool InsightMaximized { get; set; }

    private readonly KeptFields _kept = new();
    private string? _file;
    /// <summary>The file there could not be read and is still in its place.</summary>
    private bool _damaged;

    /// <summary>Takes every setting from the file's fields, or puts it there.</summary>
    private void Pass()
    {
        Language = _kept.Language(nameof(Language), Language);
        Look = _kept.Choice(nameof(Look), Look);
        WashColor = _kept.Text(nameof(WashColor), WashColor);
        WashStrength = _kept.Number(nameof(WashStrength), WashStrength);
        KeepInTray = _kept.Switch(nameof(KeepInTray), KeepInTray);
        _kept.Switches(nameof(Notices), Notices);
        _kept.Times(nameof(Reminders), Reminders);
        Begun = _kept.Switch(nameof(Begun), Begun);
        ToldRunning = _kept.Switch(nameof(ToldRunning), ToldRunning);
        JoiningTailscale = _kept.Text(nameof(JoiningTailscale), JoiningTailscale);
        TaildropSave = _kept.Switch(nameof(TaildropSave), TaildropSave);
        TaildropFolder = _kept.Text(nameof(TaildropFolder), TaildropFolder);
        ToldUpdate = _kept.Text(nameof(ToldUpdate), ToldUpdate);
        NotifiedUpdate = _kept.Text(nameof(NotifiedUpdate), NotifiedUpdate);
        TriedUpdate = _kept.Text(nameof(TriedUpdate), TriedUpdate);
        Range = _kept.Choice(nameof(Range), Range);
        Page = _kept.Choice(nameof(Page), Page);
        SidebarWidth = _kept.Number(nameof(SidebarWidth), SidebarWidth);
        SidebarHidden = _kept.Switch(nameof(SidebarHidden), SidebarHidden);
        Window = _kept.Whole(nameof(Window), Window);
        Maximized = _kept.Switch(nameof(Maximized), Maximized);
        InsightWindow = _kept.Whole(nameof(InsightWindow), InsightWindow);
        InsightMaximized = _kept.Switch(nameof(InsightMaximized), InsightMaximized);
    }

    /// <summary>The gradient, changed on the spot; <see cref="Save"/> keeps it.</summary>
    public WashChoice Wash
    {
        get => new(WashChoice.Parse(WashColor) ?? home, WashChoice.Allowed(WashStrength));
        set
        {
            (WashColor, WashStrength) = (value.Hex, value.Strength);
            Washed?.Invoke();
        }
    }

    string? IUpdateMemory.Told { get => ToldUpdate; set => Keep(ToldUpdate = value); }
    string? IUpdateMemory.Notified { get => NotifiedUpdate; set => Keep(NotifiedUpdate = value); }
    string? IUpdateMemory.Tried { get => TriedUpdate; set => Keep(TriedUpdate = value); }
    private void Keep(string? _) => Save();

    public event Action? Washed;

    /// <summary>Whether this is the user's own app, not one that plays the sample.</summary>
    public bool Kept => _file is not null;
    public bool Allows(NoticeTopic topic) => Notices.TryGetValue(topic, out bool on) ? on : NoticeTopics.OnAtFirst(topic);

    public void Allow(NoticeTopic topic, bool on)
    {
        Notices[topic] = on;
        Save();
        Allowed?.Invoke();
    }

    public event Action? Allowed;

    public static string Folder => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Rivulet");

    /// <summary>Reads the file. One that is no JSON object stays beside the new one under another name.</summary>
    public static Preferences Load(string file, uint home)
    {
        var found = new Preferences(home) { _file = file };
        try
        {
            if (File.Exists(file)) found._kept.Read(File.ReadAllBytes(file));
        }
        catch (Exception e) when (e is IOException or JsonException or UnauthorizedAccessException)
        {
            found._damaged = true;
            found.PutAside();
        }
        found.Pass();
        found._kept.Writes = true;
        return found;
    }

    /// <summary>Gives a file that cannot be read another name, as the kernel does with its own, and keeps the two newest.</summary>
    /// <returns>Whether nothing is in the way of a new file.</returns>
    private bool PutAside()
    {
        if (!_damaged) return true;
        try
        {
            string aside = _file + ".unreadable-";
            if (File.Exists(_file))
            {
                long now = (DateTime.UtcNow - DateTime.UnixEpoch).Ticks / TimeSpan.TicksPerMicrosecond;
                while (File.Exists(aside + now)) now++;
                File.Move(_file, aside + now);
            }
            _damaged = false;
            var copies = Directory.GetFiles(Path.GetDirectoryName(_file)!, Path.GetFileName(aside) + "*")
                .Select(copy => (Path: copy, Time: long.TryParse(copy.AsSpan(aside.Length), NumberStyles.None, CultureInfo.InvariantCulture, out long time) ? time : (long?)null));
            foreach (var (copy, _) in copies.Where(c => c.Time is not null).OrderByDescending(c => c.Time).Skip(2)) File.Delete(copy);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            // Tried again before anything is written in its place.
        }
        return !_damaged;
    }

    public void Save()
    {
        if (_file is null || !PutAside()) return;
        Pass();
        try
        {
            Directory.CreateDirectory(Path.GetDirectoryName(_file)!);
            string next = _file + ".new";
            File.WriteAllBytes(next, _kept.Write());
            File.Move(next, _file, overwrite: true);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            // The app works the same; only the next start forgets.
        }
    }
}
