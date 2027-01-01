using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Runtime.Versioning;
using System.Security.AccessControl;
using System.Security.Principal;

namespace Rivulet.Control;

/// <summary>
/// The kernel's named pipes: the user's own daemon first (`rivulet-` and the user's security
/// identifier), then the system service's (`rivulet`), as the command line tries them. There
/// is no password: the pipe's access list decides who may connect.
/// </summary>
[SupportedOSPlatform("windows")]
public sealed class PipeTransport(string? pipe = null) : IKernelTransport
{
    private static readonly SecurityIdentifier System = new(WellKnownSidType.LocalSystemSid, null);
    private static readonly SecurityIdentifier Administrators = new(WellKnownSidType.BuiltinAdministratorsSid, null);

    /// <summary>The system service's pipe.</summary>
    public const string Service = "rivulet";

    private volatile string? _last;

    /// <summary>The kernel reached last is the system service's.</summary>
    public bool IsService => _last == Service;

    public static IReadOnlyList<string> Candidates()
    {
        using var identity = WindowsIdentity.GetCurrent();
        return [$"rivulet-{identity.User}", Service];
    }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool WaitNamedPipe(string name, uint milliseconds);

    public async Task<IMessageChannel> Open(CancellationToken cancel)
    {
        Exception? last = null;
        foreach (string name in pipe is null ? Candidates() : [pipe])
        {
            // File.Exists can open and consume a pipe instance. Skip only a missing
            // pipe (ERROR_FILE_NOT_FOUND), allowing a busy one the usual timeout.
            if (!WaitNamedPipe($@"\\.\pipe\{name}", 1) && Marshal.GetLastWin32Error() == 2) continue;
            var stream = new NamedPipeClientStream(".", name, PipeDirection.InOut, PipeOptions.Asynchronous, TokenImpersonationLevel.Identification);
            try
            {
                await stream.ConnectAsync(TimeSpan.FromSeconds(2), cancel);
                Trust(stream, name);
                _last = name;
                return new StreamChannel(stream);
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException or TimeoutException)
            {
                await stream.DisposeAsync();
                last = e;
            }
        }
        throw last ?? new FileNotFoundException(ConnectionStatus.Absent);
    }

    /// <summary>
    /// Anyone can create a pipe with a name nobody uses yet, so the owner says whose kernel it
    /// is: the system or an administrator, and only for a user's own kernel that user.
    /// </summary>
    private static void Trust(NamedPipeClientStream stream, string name)
    {
        using var identity = WindowsIdentity.GetCurrent();
        var owner = stream.GetAccessControl().GetOwner(typeof(SecurityIdentifier));
        if (owner is null || !(owner.Equals(System) || owner.Equals(Administrators) || name != Service && owner.Equals(identity.User)))
            throw new UnauthorizedAccessException(L.Get("TheControlPipeBelongsToAnotherUser"));
    }
}
