using System.ComponentModel;
using System.Diagnostics;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>
/// The Windows service that runs the kernel. Its state is anyone's to read; changing it
/// starts this program again as an administrator, which Windows asks the user about, for that
/// one task (<see cref="Elevated"/>).
/// </summary>
public sealed class WindowsService(PipeTransport pipe) : IServiceHost
{
    private const int Cancelled = 1223;

    private string? _build;

    public ServicePhase Phase => ServiceManager.Phase();
    public bool Serves => pipe.IsService;
    public bool HasLeftover => Directory.Exists(Elevated.Folder);
    public string? OwnConfig => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "Rivulet", ServiceFiles.Name) is var file && File.Exists(file) ? file : null;

    public async Task<string?> Bundled()
    {
        if (_build is not null || KernelProgram.Bundled is not { } program) return _build;
        try
        {
            var (output, exit) = await KernelProgram.Run(program, "--version");
            _build = exit == 0 ? output.Trim().Split(' ')[^1] : null;
        }
        catch (Win32Exception)
        {
            // Not a program this Windows runs.
        }
        return _build;
    }

    public async Task<ServiceResult?> Do(ServiceTask task)
    {
        // The configuration holds passwords, so only this user and administrators may listen.
        string name = $"rivulet-app-{Guid.NewGuid():N}";
        using var identity = WindowsIdentity.GetCurrent();
        var access = new PipeSecurity();
        foreach (var who in new[] { identity.User!, new(WellKnownSidType.BuiltinAdministratorsSid, null) }) access.AddAccessRule(new(who, PipeAccessRights.FullControl, AccessControlType.Allow));
        await using var server = NamedPipeServerStreamAcl.Create(name, PipeDirection.InOut, 1, PipeTransmissionMode.Byte, PipeOptions.Asynchronous, 0, 0, access);
        Process helper;
        try
        {
            helper = await Task.Run(() => Process.Start(new ProcessStartInfo(Environment.ProcessPath!, $"{Elevated.Switch} {name} {L.Language}") { UseShellExecute = true, Verb = "runas" })) ?? throw new IOException(L.Get("FailedToStart"));
        }
        catch (Win32Exception e) when (e.NativeErrorCode == Cancelled)
        {
            return null;
        }
        using (helper)
        {
            // Its end closes the pipe too, but not before it opened it.
            using var gone = new CancellationTokenSource();
            _ = helper.WaitForExitAsync().ContinueWith(_ => gone.Cancel(), TaskScheduler.Default);
            try
            {
                await server.WaitForConnectionAsync(gone.Token);
            }
            catch (OperationCanceledException)
            {
                return new(L.Get("AdministratorTaskDidNotStart"));
            }
            await server.WriteAsync(Encoding.UTF8.GetBytes(ServiceWire.Write(task) + "\n"));
            using var reader = new StreamReader(server, Encoding.UTF8, leaveOpen: true);
            return ServiceWire.Result(await reader.ReadLineAsync()) ?? new(L.Get("AdministratorTaskWasInterrupted"));
        }
    }
}

/// <summary>This program as an administrator: takes one task from the app that started it, answers and ends. It shows nothing.</summary>
public static class Elevated
{
    public const string Switch = "--elevated";

    /// <summary>Where the service keeps its configuration, readable by administrators only.</summary>
    public static readonly string Folder = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData), "Rivulet");

    // As the kernel makes the directory (`secure_dir`).
    private const string Private = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

    public static void Serve(string pipe)
    {
        using var client = new NamedPipeClientStream(".", pipe, PipeDirection.InOut, PipeOptions.None, TokenImpersonationLevel.Identification);
        client.Connect(5000);
        using var reader = new StreamReader(client, Encoding.UTF8, leaveOpen: true);
        if (ServiceWire.Task(reader.ReadLine()) is not { } task) return;
        ServiceResult result;
        try
        {
            result = Do(task);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or Win32Exception or TimeoutException)
        {
            result = new(e.Message);
        }
        client.Write(Encoding.UTF8.GetBytes(ServiceWire.Write(result) + "\n"));
        client.WaitForPipeDrain();
    }

    /// <summary>Does it here: this program is an administrator.</summary>
    public static ServiceResult Do(ServiceTask task)
    {
        switch (task.Verb)
        {
            case ServiceVerb.Start:
                ServiceManager.Start(TimeSpan.FromSeconds(30));
                return ServiceResult.Done;
            case ServiceVerb.Stop:
                ServiceManager.Stop(TimeSpan.FromSeconds(60));
                return ServiceResult.Done;
            case ServiceVerb.Uninstall:
                return Kernel("uninstall");
        }
        Action? undo = null;
        // The app cannot look into the folder, so it may ask for a configuration that is not there.
        if ((task.Config ?? (ServiceFiles.Has(Folder) ? null : ServiceModel.EmptyConfig)) is { } config)
        {
            Protect();
            undo = ServiceFiles.Place(Folder, config, DateTime.Now);
        }
        var result = Kernel("install", "--allow-console-user");
        if (result.Error is not null) undo?.Invoke();
        return result;
    }

    private static ServiceResult Kernel(params string[] args)
    {
        // Uninstalling works with the installed kernel too.
        if ((KernelProgram.Bundled ?? KernelProgram.Path) is not { } program) return new(L.Get("CannotFindRivuletExe"));
        var (output, exit) = KernelProgram.Run(program, ["--json", "service", .. args]).GetAwaiter().GetResult();
        return ServiceResult.Of(output, exit);
    }

    /// <summary>
    /// Makes the service's directory so that only the system and administrators may open it.
    /// `ProgramData` lets everyone create entries: one that someone else can change was put
    /// there by them and is not written to.
    /// </summary>
    private static void Protect()
    {
        var folder = new DirectoryInfo(Folder);
        // An empty one is nobody's loss, whoever made it.
        if (folder is { Exists: true, LinkTarget: null } && !folder.EnumerateFileSystemInfos().Any())
        {
            folder.Delete();
            folder.Refresh();
        }
        if (!folder.Exists)
        {
            var access = new DirectorySecurity();
            access.SetSecurityDescriptorSddlForm(Private);
            folder.Create(access);
            folder.Refresh();
        }
        SecurityIdentifier system = new(WellKnownSidType.LocalSystemSid, null), administrators = new(WellKnownSidType.BuiltinAdministratorsSid, null);
        bool Trusted(IdentityReference? who) => system.Equals(who) || administrators.Equals(who);
        var there = folder.GetAccessControl();
        if (folder.LinkTarget is not null || !Trusted(there.GetOwner(typeof(SecurityIdentifier))) || !there.AreAccessRulesProtected
            || there.GetAccessRules(true, true, typeof(SecurityIdentifier)).Cast<FileSystemAccessRule>().Any(r => r.AccessControlType == AccessControlType.Allow && !Trusted(r.IdentityReference)))
            throw new UnauthorizedAccessException(L.F("OtherUsersCanModifyDeleteItBefore", Folder));
    }
}

/// <summary>The service manager's few calls.</summary>
public static partial class ServiceManager
{
    private const string Name = "rivulet";
    private const uint Connect = 0x1, QueryStatus = 0x4, StartRight = 0x10, StopRight = 0x20;
    private const int NotInstalled = 1060, NotActive = 1062, AlreadyRunning = 1056;
    private const uint Stopped = 1, Running = 4;

    [StructLayout(LayoutKind.Sequential)]
    private struct Status
    {
        public uint Type, State, Accepted, ExitCode, ServiceExitCode, CheckPoint, WaitHint;
    }

    [LibraryImport("advapi32.dll", EntryPoint = "OpenSCManagerW", SetLastError = true, StringMarshalling = StringMarshalling.Utf16)]
    private static partial nint OpenManager(string? machine, string? database, uint access);

    [LibraryImport("advapi32.dll", EntryPoint = "OpenServiceW", SetLastError = true, StringMarshalling = StringMarshalling.Utf16)]
    private static partial nint OpenService(nint manager, string name, uint access);

    [LibraryImport("advapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool QueryServiceStatus(nint service, out Status status);

    [LibraryImport("advapi32.dll", EntryPoint = "StartServiceW", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool StartService(nint service, uint count, nint args);

    [LibraryImport("advapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool ControlService(nint service, uint control, out Status status);

    [LibraryImport("advapi32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool CloseServiceHandle(nint handle);

    /// <summary>Opens the service for a moment; null when it is not installed.</summary>
    private static T? With<T>(uint access, Func<nint, T> body) where T : struct
    {
        nint manager = OpenManager(null, null, Connect);
        if (manager == 0) throw new Win32Exception();
        try
        {
            nint service = OpenService(manager, Name, access);
            if (service == 0) return Marshal.GetLastPInvokeError() == NotInstalled ? null : throw new Win32Exception();
            try
            {
                return body(service);
            }
            finally
            {
                CloseServiceHandle(service);
            }
        }
        finally
        {
            CloseServiceHandle(manager);
        }
    }

    private static uint State(nint service) => QueryServiceStatus(service, out var status) ? status.State : throw new Win32Exception();

    public static ServicePhase Phase()
    {
        try
        {
            return With(QueryStatus, State) switch { null => ServicePhase.Missing, Stopped => ServicePhase.Stopped, Running => ServicePhase.Running, _ => ServicePhase.Changing };
        }
        catch (Win32Exception)
        {
            return ServicePhase.Missing;
        }
    }

    public static void Start(TimeSpan limit) => Reach(StartRight, Running, limit, service => StartService(service, 0, 0) || Marshal.GetLastPInvokeError() == AlreadyRunning);
    public static void Stop(TimeSpan limit) => Reach(StopRight, Stopped, limit, service => ControlService(service, 1, out _) || Marshal.GetLastPInvokeError() == NotActive);

    private static void Reach(uint right, uint goal, TimeSpan limit, Func<nint, bool> ask)
    {
        var until = Stopwatch.StartNew();
        _ = With(right | QueryStatus, service =>
        {
            if (!ask(service)) throw new Win32Exception();
            while (State(service) is var state && state != goal)
            {
                // A start that ends stopped has failed.
                if (until.Elapsed > limit || goal == Running && state == Stopped) throw new TimeoutException(goal == Running ? L.Get("ServiceFailedToStart") : L.Get("ServiceFailedToStop"));
                Thread.Sleep(200);
            }
            return true;
        }) ?? throw new Win32Exception(NotInstalled);
    }
}
