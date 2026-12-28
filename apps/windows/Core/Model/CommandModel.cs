namespace Rivulet;

/// <summary>Where Windows looks for commands: folders, one after another between semicolons.</summary>
public static class SearchPath
{
    /// <summary>With the folder after the others. A semicolon at the end stays at the end, so that <see cref="Without"/> gives back exactly what was there.</summary>
    /// <param name="path">The value as it is stored; null when there is none.</param>
    public static string With(string? path, string folder)
    {
        if (path is null) return folder;
        var parts = path.Split(';').ToList();
        parts.Insert(parts[^1].Length == 0 ? parts.Count - 1 : parts.Count, folder);
        return string.Join(';', parts);
    }

    /// <summary>Without the folder; null when nothing else is in it.</summary>
    public static string? Without(string? path, Func<string, bool> folder) =>
        path?.Split(';').Where(p => !folder(p)).ToList() is { Count: > 0 } left ? string.Join(';', left) : null;
}

/// <summary>What decides whether a terminal finds `rivulet`: Windows, or the sample's.</summary>
public interface ICommandHost
{
    /// <summary>Where the service's programs are.</summary>
    string Folder { get; }
    /// <summary>The user's own search path as it is stored, with its variables; null when there is none. Setting it tells the running programs.</summary>
    string? Path { get; set; }
    /// <summary>The computer's search path, looked through before the user's.</summary>
    string? Shared { get; }
    /// <summary>A stored folder with its variables filled in.</summary>
    string Expand(string folder);
    /// <summary>The program in a folder; null when there is none.</summary>
    string? Program(string folder);
}

/// <summary>
/// The command `rivulet` for the user's terminals and for what runs in them: the folder the
/// service's programs are in, in the user's own search path. That needs no administrator, and
/// only administrators can put anything into the folder. It leaves the path with the service.
/// </summary>
public sealed class CommandModel
{
    private readonly ICommandHost _host;
    private readonly ServiceModel _service;

    public CommandModel(ServiceModel service, ICommandHost host)
    {
        (_service, _host) = (service, host);
        service.Changed += Refresh;
        Refresh();
    }

    public event Action? Changed;

    public bool On { get; private set; }
    /// <summary>The program itself, for a terminal that does not find the command.</summary>
    public string? Program => _host.Program(_host.Folder);
    /// <summary>There is a program to run, or something to take back.</summary>
    public bool CanSet { get; private set; }
    /// <summary>Another `rivulet` a terminal finds, which the switch neither made nor removes.</summary>
    public string? Other { get; private set; }
    public string? Error { get; private set; }

    private bool Ours(string folder)
    {
        static string Plain(string f) => f.Trim().Trim('"').TrimEnd('\\');
        return string.Equals(Plain(_host.Expand(folder)), Plain(_host.Folder), StringComparison.OrdinalIgnoreCase);
    }

    private static string[] Folders(string? path) => path?.Split(';', StringSplitOptions.RemoveEmptyEntries) ?? [];

    /// <summary>Looks again: the service may have gone, and the path is anyone's to change.</summary>
    public void Refresh()
    {
        var before = (On, CanSet, Other, Error);
        bool there = _host.Program(_host.Folder) is not null;
        On = Folders(_host.Path).Any(Ours);
        if (On && !there && _service is { Busy: null, Phase: ServicePhase.Missing }) Write(false);
        CanSet = On || there;
        Other = Folders(_host.Shared).Concat(Folders(_host.Path).Where(f => !Ours(f))).Select(f => _host.Program(_host.Expand(f))).FirstOrDefault(p => p is not null);
        if (before != (On, CanSet, Other, Error)) Changed?.Invoke();
    }

    public void Set(bool on)
    {
        Error = null;
        if (on != Folders(_host.Path).Any(Ours)) Write(on);
        Refresh();
        Changed?.Invoke();
    }

    private void Write(bool on)
    {
        try
        {
            _host.Path = on ? SearchPath.With(_host.Path, _host.Folder) : SearchPath.Without(_host.Path, Ours);
            On = on;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or System.Security.SecurityException)
        {
            Error = e.Message;
        }
    }
}
