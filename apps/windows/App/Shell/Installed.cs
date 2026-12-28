using System.ComponentModel;
using System.Diagnostics;
using System.Xml;
using System.Xml.Linq;
using Windows.Management.Deployment;

namespace Rivulet.App;

/// <summary>The applications of this computer: those with a window open, and those of the start menu.</summary>
public static class Installed
{
    public static Task<IReadOnlyList<AppFound>> Find() => Task.Run<IReadOnlyList<AppFound>>(() =>
    {
        var found = new Dictionary<string, AppFound>(StringComparer.OrdinalIgnoreCase);
        void Add(string? title, string? path, bool running)
        {
            if (path is null || !path.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) || !File.Exists(path)) return;
            string name = Path.GetFileName(path);
            if (found.ContainsKey(name)) return;
            // Without a name of its own it has the one the program gives itself.
            title ??= FileVersionInfo.GetVersionInfo(path).FileDescription;
            found[name] = new(string.IsNullOrWhiteSpace(title) ? Path.GetFileNameWithoutExtension(path) : title.Trim(), name, path, running);
        }
        foreach (var process in Process.GetProcesses())
        {
            using (process)
            {
                try
                {
                    if (process.MainWindowHandle != 0 && process.Id != Environment.ProcessId && process.MainModule is { FileName: var path } module) Add(module.FileVersionInfo.FileDescription, path, true);
                }
                catch (Exception e) when (e is Win32Exception or InvalidOperationException)
                {
                    // Ended meanwhile, or not ours to look into.
                }
            }
        }
        foreach (var (title, path) in Menu().Concat(Packages()).OrderBy(a => a.Title is null).ThenBy(a => a.Title?.Length)) Add(title, path, false);
        return [.. found.Values.OrderBy(a => a.Title, StringComparer.CurrentCultureIgnoreCase)];
    });

    /// <summary>The start menu's shortcuts, of everybody and of the user.</summary>
    private static IEnumerable<(string? Title, string? Path)> Menu()
    {
        string[] places = [Environment.GetFolderPath(Environment.SpecialFolder.CommonPrograms), Environment.GetFolderPath(Environment.SpecialFolder.Programs)];
        foreach (string file in places.Where(Directory.Exists).SelectMany(p => Directory.EnumerateFiles(p, "*.lnk", new EnumerationOptions { RecurseSubdirectories = true, IgnoreInaccessible = true })))
        {
            (string Path, bool Told)? target = null;
            try
            {
                target = ShellLink.Target(File.ReadAllBytes(file));
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException)
            {
            }
            if (target is var (path, told) && !Uninstaller(path)) yield return (told ? null : Path.GetFileNameWithoutExtension(file), path);
        }
    }

    private static bool Uninstaller(string path) => Path.GetFileName(path).StartsWith("unins", StringComparison.OrdinalIgnoreCase);

    /// <summary>The apps that came as packages, from the store or with Windows.</summary>
    private static List<(string? Title, string? Path)> Packages()
    {
        var found = new List<(string?, string?)>();
        try
        {
            foreach (var package in new PackageManager().FindPackagesForUser(""))
            {
                try
                {
                    if (package.IsFramework || package.IsResourcePackage || package.GetAppListEntries() is not { Count: > 0 } entries) continue;
                    string folder = package.InstalledLocation.Path;
                    // An entry is named, and the manifest says which program is its.
                    var programs = XDocument.Load(Path.Combine(folder, "AppxManifest.xml")).Descendants().Where(e => e.Name.LocalName == "Application")
                        .ToDictionary(e => (string?)e.Attribute("Id") ?? "", e => (string?)e.Attribute("Executable"));
                    foreach (var entry in entries)
                        if (programs.GetValueOrDefault(entry.AppUserModelId[(entry.AppUserModelId.IndexOf('!') + 1)..]) is { } program) found.Add((entry.DisplayInfo.DisplayName, Path.Combine(folder, program)));
                }
                catch (Exception e) when (e is IOException or UnauthorizedAccessException or XmlException or System.Runtime.InteropServices.COMException or ArgumentException)
                {
                    // One that is broken or half removed.
                }
            }
        }
        catch (Exception e) when (e is UnauthorizedAccessException or System.Runtime.InteropServices.COMException)
        {
        }
        return found;
    }
}
