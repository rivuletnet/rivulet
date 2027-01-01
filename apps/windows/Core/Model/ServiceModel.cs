using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>What Windows says about the service that runs the kernel; `Missing` when there is none.</summary>
public enum ServicePhase { Missing, Stopped, Changing, Running }

public enum ServiceVerb { Install, Start, Stop, Uninstall }

/// <summary>What an administrator is asked to do.</summary>
/// <param name="Verb">Installing again replaces the programs and starts them, so it is also how to update.</param>
/// <param name="Config">The configuration to start with; the one that is there stays when null.</param>
public sealed record ServiceTask(ServiceVerb Verb, string? Config = null);

/// <summary>How a <see cref="ServiceTask"/> ended.</summary>
/// <param name="Error">Why it failed, in words; null when it did not.</param>
public sealed record ServiceResult(string? Error = null)
{
    public static readonly ServiceResult Done = new();

    /// <summary>What `rivulet --json service …` printed: its report, or `{"error":{…}}`.</summary>
    public static ServiceResult Of(string output, int exit)
    {
        foreach (string line in output.Split('\n', StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries))
        {
            if (line[0] != '{') continue;
            try
            {
                using var report = JsonDocument.Parse(line);
                if (report.RootElement.TryGetProperty("error", out var error)) return new(Text(error));
                if (exit == 0) return Done;
            }
            catch (JsonException)
            {
                // Something else the command said.
            }
        }
        string said = output.Trim();
        return exit == 0 ? Done : new(said.Length > 0 ? said : L.F("CoreExitedWithCode", exit));
    }

    private static string Text(JsonElement error)
    {
        string message = error.TryGetProperty("message", out var m) ? m.GetString() ?? "" : "";
        var code = error.TryGetProperty("reason_code", out var c) ? c.Deserialize<ReasonCode?>(Wire.Options) : null;
        var args = error.TryGetProperty("params", out var p) ? p.Deserialize<Dictionary<string, JsonElement>>(Wire.Options) : null;
        // These only repeat which command it was; the message says what went wrong.
        return code is ReasonCode.ServiceInstallFailed or ReasonCode.ServiceUninstallFailed && message.Length > 0 ? message : ReasonText.Of(code, args, message);
    }
}

/// <summary>What went wrong and what to do about it.</summary>
/// <param name="Why">What the system or the kernel said, for whoever asks.</param>
public sealed record ServiceTrouble(string Text, string? Why = null);

/// <summary>The system's side of the service: Windows, or the sample's.</summary>
public interface IServiceHost
{
    ServicePhase Phase { get; }
    /// <summary>The app talks to the service's kernel, not to one the user started.</summary>
    bool Serves { get; }
    /// <summary>An earlier installation may have left its configuration.</summary>
    bool HasLeftover { get; }
    /// <summary>The configuration of the user's own kernel; null when there is none.</summary>
    string? OwnConfig { get; }
    /// <summary>The build of the kernel beside the app; null when it came without one.</summary>
    Task<string?> Bundled();
    /// <summary>Asks for an administrator once and does it; null when the user said no.</summary>
    Task<ServiceResult?> Do(ServiceTask task);
}

/// <summary>Which configuration a first installation starts with.</summary>
public enum ServiceStart { Leftover, Own, Empty }

/// <summary>Installs, starts, stops, updates and removes the service that runs the kernel.</summary>
public sealed class ServiceModel
{
    /// <summary>A kernel that connects everything directly, until something is imported.</summary>
    public const string EmptyConfig = "{\n  \"final\": \"direct\"\n}\n";

    private readonly KernelStore _store;
    private readonly IServiceHost _host;
    private string? _bundled;

    public ServiceModel(KernelStore store, IServiceHost host)
    {
        (_store, _host) = (store, host);
        Phase = host.Phase;
        _ = Ask();
    }

    public event Action? Changed;

    public ServicePhase Phase { get; private set; }
    /// <summary>What is being done now.</summary>
    public ServiceVerb? Busy { get; private set; }
    public string? Error { get; private set; }
    private ServiceVerb _last;
    /// <summary>What the last thing asked for failed with; null when it did not.</summary>
    public ServiceTrouble? Failed => Error is not { } why ? null : new(_last switch
    {
        ServiceVerb.Install => L.Get("InstallationFailedTryAgainIfItKeeps"),
        ServiceVerb.Start => L.Get("FailedToStartTryAgainIfIt"),
        ServiceVerb.Stop => L.Get("FailedToStopTryAgainIfIt"),
        _ => L.Get("UninstallIncompleteTryAgainIfItKeeps"),
    }, why);
    /// <summary>Windows says the service runs, and its kernel does not answer; null while it does.</summary>
    public ServiceTrouble? Silent => Phase == ServicePhase.Running && _store.Status is ConnectionStatus.Retrying { Reason: var why }
        ? new(L.Get("TheServiceIsRunningButNotResponding"), why == ConnectionStatus.Absent ? null : why) : null;
    /// <summary>The user did not let an administrator's program do the last thing asked for.</summary>
    public bool Refused { get; private set; }
    public bool HasLeftover => _host.HasLeftover;
    public string? OwnConfig => _host.OwnConfig;
    private bool _rests;
    /// <summary>The user stopped or removed it here, or is having it changed, so its silence is no news.</summary>
    public bool IsMeantToRest => _rests || Busy is not null;
    /// <summary>The app brought a kernel to install.</summary>
    public bool CanInstall => _bundled is not null;

    /// <summary>The build an update would bring: the app's kernel is not the one the service runs.</summary>
    public string? Update => _bundled is { } mine && Busy is null && Phase == ServicePhase.Running && _host.Serves && _store.Status.IsOpen && _store.Info is { Build: { Length: > 0 } build } && build != mine ? mine : null;

    public IReadOnlyList<ServiceStart> Starts
    {
        get
        {
            var all = new List<ServiceStart>();
            if (_host.HasLeftover) all.Add(ServiceStart.Leftover);
            if (_host.OwnConfig is not null) all.Add(ServiceStart.Own);
            return [.. all, ServiceStart.Empty];
        }
    }

    private async Task Ask()
    {
        _bundled = await _host.Bundled();
        Changed?.Invoke();
    }

    /// <summary>Looks at the service again.</summary>
    public void Refresh()
    {
        var phase = _host.Phase;
        if (phase == Phase) return;
        Phase = phase;
        Changed?.Invoke();
    }

    /// <summary>Installs for the first time.</summary>
    public Task Install(ServiceStart start)
    {
        string? config;
        try
        {
            config = start switch
            {
                ServiceStart.Own when _host.OwnConfig is { } path => File.ReadAllText(path),
                ServiceStart.Empty => EmptyConfig,
                _ => null,
            };
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            (_last, Error) = (ServiceVerb.Install, e.Message);
            Changed?.Invoke();
            return Task.CompletedTask;
        }
        return Do(new(ServiceVerb.Install, config));
    }

    /// <summary>Puts the app's kernel in place of the installed one and starts it; the configuration stays.</summary>
    public Task Replace() => Do(new(ServiceVerb.Install));
    public Task Start() => Do(new(ServiceVerb.Start));
    public Task Stop() => Do(new(ServiceVerb.Stop));
    public Task Uninstall() => Do(new(ServiceVerb.Uninstall));

    private async Task Do(ServiceTask task)
    {
        if (Busy is not null) return;
        (Busy, _last, Error, Refused) = (task.Verb, task.Verb, null, false);
        Changed?.Invoke();
        try
        {
            var result = await _host.Do(task);
            (Error, Refused) = (result?.Error, result is null);
            if (result is { Error: null }) _rests = task.Verb is ServiceVerb.Stop or ServiceVerb.Uninstall;
            // The service answers a moment after it started; asking now beats the usual wait.
            if (result is not null && task.Verb is ServiceVerb.Install or ServiceVerb.Start) _store.Reconnect();
        }
        catch (Exception e) when (e is IOException or JsonException or System.ComponentModel.Win32Exception)
        {
            Error = e.Message;
        }
        Busy = null;
        Phase = _host.Phase;
        Changed?.Invoke();
    }
}

/// <summary>The service's own configuration file, which only administrators may touch.</summary>
public static class ServiceFiles
{
    public const string Name = "config.jsonc";

    /// <summary>
    /// Puts a first configuration into the service's directory. One that is there is kept
    /// under another name.
    /// </summary>
    /// <returns>Takes it back, when the installation fails.</returns>
    public static Action Place(string folder, string text, DateTime now)
    {
        string file = Path.Combine(folder, Name), made = file + ".new";
        string? old = File.Exists(file) ? $"{file}.{now:yyyyMMdd-HHmmss}.bak" : null;
        File.WriteAllText(made, text);
        if (old is not null) File.Move(file, old);
        File.Move(made, file);
        return () =>
        {
            File.Delete(file);
            if (old is not null) File.Move(old, file);
        };
    }

    public static bool Has(string folder) => File.Exists(Path.Combine(folder, Name));
}

/// <summary>What the app and its elevated copy say to each other: a line of JSON each way.</summary>
public static class ServiceWire
{
    public static string Write(ServiceTask task) => new JsonObject { ["verb"] = task.Verb.ToString(), ["config"] = task.Config }.ToJsonString();
    public static string Write(ServiceResult result) => new JsonObject { ["error"] = result.Error }.ToJsonString();

    public static ServiceTask? Task(string? line) =>
        Read(line) is { } o && Enum.TryParse(o["verb"]?.GetValue<string>(), out ServiceVerb verb) ? new(verb, o["config"]?.GetValue<string>()) : null;

    public static ServiceResult? Result(string? line) => Read(line) is { } o ? new(o["error"]?.GetValue<string>()) : null;

    private static JsonObject? Read(string? line)
    {
        try
        {
            return line is null ? null : JsonNode.Parse(line) as JsonObject;
        }
        catch (JsonException)
        {
            return null;
        }
    }
}
