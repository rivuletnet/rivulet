using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// The kernel for one configuration that is not in use: what can be asked of such a one goes
/// out with its name, and what is only about the one in use does not go out at all. So a
/// model given this instead of the kernel's connection cannot touch the wrong configuration.
/// </summary>
public sealed class ProfileConnection(IKernelConnection kernel, string name) : IKernelConnection
{
    /// <summary>What does not name a configuration and is no configuration's.</summary>
    private static readonly HashSet<string> General = [Methods.ConfigSchema.Name, Methods.ConfigImport.Name, Methods.DeviceGet.Name, Methods.SubscriptionParse.Name];

    private volatile string? _ended;

    /// <summary>Asks nothing any more, for a reason: the name is not that configuration's now. Null takes it back.</summary>
    public void End(string? reason) => _ended = reason;

    private object? Named(string method, object? parameters) => _ended is { } reason ? throw new RpcException(ErrorCode.NotFound, reason) : parameters switch
    {
        ConfigQuery q => q with { Profile = name },
        ProfileQuery q => q with { Profile = name },
        PlanRequest q when method == Methods.ConfigPlan.Name => q with { Profile = name },
        WritePatch q => q with { Profile = name },
        Takeover q => q with { Profile = name },
        HandBack q => q with { Profile = name },
        SubscriptionUpdate q => q with { Profile = name },
        Rollback q => q with { Profile = name },
        _ when General.Contains(method) => parameters,
        _ => throw new RpcException(ErrorCode.Unsupported, $"{method} is about the configuration in use"),
    };

    /// <summary>The events are the kernel's, which the store of the one in use hears.</summary>
    public IAsyncEnumerable<KernelSignal> Signals => AsyncEnumerable.Empty<KernelSignal>();
    public void Start() { }
    public void Stop() { }
    public void Subscribe(IReadOnlySet<EventKind> kinds) { }

    public async Task<R> Call<P, R>(RpcMethod<P, R> method, P parameters, TimeSpan? timeout = null, CancellationToken cancel = default) =>
        await kernel.Call(method, (P)Named(method.Name, parameters)!, timeout, cancel);
}
