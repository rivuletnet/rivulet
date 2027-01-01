using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>Opening with Windows: a value under the user's own Run key, there only while the switch is on.</summary>
public static class Startup
{
    private const string Run = @"Software\Microsoft\Windows\CurrentVersion\Run", Approved = @"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run", Name = "Rivulet";

    private static string Command => $"\"{Environment.ProcessPath}\" {Options.HiddenSwitch}";

    /// <summary>On when this copy of the app is named and the user did not turn it off in Windows' own list.</summary>
    public static bool On
    {
        get
        {
            using var run = Registry.CurrentUser.OpenSubKey(Run);
            using var approved = Registry.CurrentUser.OpenSubKey(Approved);
            return run?.GetValue(Name) as string == Command && !(approved?.GetValue(Name) is byte[] { Length: > 0 } state && (state[0] & 1) == 1);
        }
        set
        {
            using var run = Registry.CurrentUser.CreateSubKey(Run);
            if (value) run.SetValue(Name, Command); else run.DeleteValue(Name, throwOnMissingValue: false);
            using var approved = Registry.CurrentUser.OpenSubKey(Approved, writable: true);
            approved?.DeleteValue(Name, throwOnMissingValue: false);
        }
    }

    /// <summary>Turns it on for a proxy that begins to run; where the registry does not allow it, the switch in the settings stays off.</summary>
    public static void TryOn()
    {
        try
        {
            On = true;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or System.Security.SecurityException)
        {
            // The proxy runs all the same.
        }
    }

    /// <summary>The installed app takes over from a copy elsewhere that opened with Windows until now.</summary>
    public static void Adopt()
    {
        if (!Environment.ProcessPath!.StartsWith(Programs.Folder, StringComparison.OrdinalIgnoreCase)) return;
        using var run = Registry.CurrentUser.OpenSubKey(Run, writable: true);
        if (run?.GetValue(Name) is string command && command != Command) run.SetValue(Name, Command);
    }
}

/// <summary>Where the service's programs are, and the app when it was installed.</summary>
public static class Programs
{
    public static readonly string Folder = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "Rivulet");
}

/// <summary>The kernel's program on this computer, for what works without a running kernel.</summary>
public static class KernelProgram
{
    private const string File = "rivulet.exe";

    public static string? Path { get; } = new[]
    {
        System.AppContext.BaseDirectory, Programs.Folder,
    }.Concat((Environment.GetEnvironmentVariable("PATH") ?? "").Split(';', StringSplitOptions.RemoveEmptyEntries)).Select(Program).FirstOrDefault(p => p is not null);

    public static string? Program(string folder)
    {
        try
        {
            string path = System.IO.Path.Combine(folder, File);
            return System.IO.File.Exists(path) ? path : null;
        }
        catch (ArgumentException)
        {
            return null;
        }
    }

    /// <summary>The one that came with the app; null when the app came without.</summary>
    public static string? Bundled { get; } = Program(System.AppContext.BaseDirectory);

    /// <summary>A kernel command without a window, to be written to and read from.</summary>
    public static ProcessStartInfo Start(string program, IReadOnlyList<string> args)
    {
        var start = new ProcessStartInfo(program, args)
        {
            RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true, CreateNoWindow = true,
            StandardInputEncoding = new UTF8Encoding(false), StandardOutputEncoding = Encoding.UTF8, StandardErrorEncoding = Encoding.UTF8,
        };
        // A developer's directories are not the ones meant.
        foreach (string name in start.Environment.Keys.Where(k => k.StartsWith("RIVULET_", StringComparison.OrdinalIgnoreCase)).ToList()) start.Environment.Remove(name);
        return start;
    }

    /// <summary>Runs a kernel command. Text for it goes through the input, never the command line.</summary>
    /// <returns>What it printed, or what it complained about when it printed nothing.</returns>
    public static async Task<(string Output, int Exit)> Run(string program, IReadOnlyList<string> args, string? input = null)
    {
        using var process = Process.Start(Start(program, args)) ?? throw new IOException(program);
        var output = process.StandardOutput.ReadToEndAsync();
        var problem = process.StandardError.ReadToEndAsync();
        if (input is not null) await process.StandardInput.WriteAsync(input).ConfigureAwait(false);
        process.StandardInput.Close();
        string said = await output.ConfigureAwait(false), complaint = await problem.ConfigureAwait(false);
        await process.WaitForExitAsync().ConfigureAwait(false);
        return (said.Trim().Length > 0 ? said : complaint, process.ExitCode);
    }

    public static Task<(string Output, int Exit)> Run(string program, string arg) => Run(program, [arg]);

    /// <summary>The hash of a password, as the panel's accounts keep it.</summary>
    public static async Task<string> Hash(string password)
    {
        var (output, exit) = await Run(Path ?? throw new IOException(L.F("CannotFind", File)), ["passwd"], password + "\n");
        string said = output.Trim();
        return exit == 0 && said.StartsWith("$argon2", StringComparison.Ordinal) ? said : throw new IOException(said.Length > 0 ? said : L.Get("CouldNotHashThePassword"));
    }
}

/// <summary>Reads a first configuration with the program that came with the app.</summary>
public sealed class KernelFirstReader : IFirstReader
{
    public async Task<FirstProfile> Read(ConfigImportInput input)
    {
        if ((KernelProgram.Bundled ?? KernelProgram.Path) is not { } program) throw new FirstFailure(FirstTrouble.Program);
        try
        {
            var (output, exit) = await KernelProgram.Run(program, ["config", "import", "--first-profile", "--json", "-"], System.Text.Json.JsonSerializer.Serialize(input, Wire.Options));
            return FirstProfile.Of(output, exit);
        }
        catch (Exception e) when (e is IOException or System.ComponentModel.Win32Exception)
        {
            throw new FirstFailure(FirstTrouble.Program, e.Message);
        }
    }
}

/// <summary>The user's search path in the registry.</summary>
public sealed partial class CommandHost : ICommandHost
{
    private const string User = "Environment", Computer = @"SYSTEM\CurrentControlSet\Control\Session Manager\Environment", Value = "Path";

    [LibraryImport("user32.dll", EntryPoint = "SendMessageTimeoutW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial nint SendMessage(nint window, uint message, nint w, string l, uint flags, uint milliseconds, out nint result);

    public string Folder => Programs.Folder;

    private static string? Read(RegistryKey root, string name)
    {
        using var key = root.OpenSubKey(name);
        return key?.GetValue(Value, null, RegistryValueOptions.DoNotExpandEnvironmentNames) as string;
    }

    public string? Shared => Read(Registry.LocalMachine, Computer);

    public string? Path
    {
        get => Read(Registry.CurrentUser, User);
        set
        {
            using (var key = Registry.CurrentUser.CreateSubKey(User))
            {
                if (value is null) key.DeleteValue(Value, throwOnMissingValue: false);
                // Of the kind it was: only one of the two has its variables filled in.
                else key.SetValue(Value, value, key.GetValue(Value) is null ? RegistryValueKind.ExpandString : key.GetValueKind(Value));
            }
            // Explorer hands its programs the path it knows. A window that hangs is not waited for.
            Task.Run(() => SendMessage(0xffff, 0x001A, 0, "Environment", 0x0002, 1000, out _));
        }
    }

    public string Expand(string folder) => Environment.ExpandEnvironmentVariables(folder);
    public string? Program(string folder) => KernelProgram.Program(folder);
}
