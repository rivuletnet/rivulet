using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// How long a kernel that does not answer is waited for before the user is offered something
/// to do about it. The service brings its kernel back by itself, and Windows the service,
/// which takes a moment.
/// </summary>
public sealed class KernelWait
{
    public static readonly TimeSpan Patience = TimeSpan.FromSeconds(12);

    private DateTime? _since;
    private ServicePhase? _phase;
    /// <summary>It answered before, and an attempt to reach it failed since.</summary>
    private bool _had, _tried;

    /// <summary>Whether it is still expected to answer by itself.</summary>
    /// <param name="busy">Something is being done to the service now.</param>
    /// <param name="rests">The user stopped it, so nothing brings it back.</param>
    public bool Look(DateTime now, ConnectionStatus status, ServicePhase phase, bool busy, bool rests)
    {
        bool changed = phase != _phase;
        _phase = phase;
        if (status.IsOpen)
        {
            (_had, _tried, _since) = (true, false, null);
            return false;
        }
        // From when it was lost, or from when the service started.
        if (busy || phase == ServicePhase.Changing || changed && phase == ServicePhase.Running) _since = now;
        _since ??= now;
        _tried |= status is ConnectionStatus.Retrying;
        if (busy || !_tried || phase == ServicePhase.Changing) return true;
        return (phase == ServicePhase.Running || phase == ServicePhase.Stopped && _had && !rests) && now - _since < Patience;
    }
}
