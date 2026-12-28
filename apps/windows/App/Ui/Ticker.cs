using Microsoft.UI.Dispatching;
using Windows.Foundation;

namespace Rivulet.App;

/// <summary>
/// Calls again and again, or once a while after it was started. It holds what it calls only
/// while it runs: Windows keeps its own timers' handlers, and with them a page nobody shows any more.
/// </summary>
/// <param name="every">How long from one call to the next.</param>
public sealed class Ticker(TimeSpan every, Action call, bool once = false)
{
    private DispatcherQueueTimer? _timer;

    public bool Runs => _timer is not null;

    /// <summary>Starts it, from the beginning when it runs already.</summary>
    /// <param name="after">Another time than the usual one.</param>
    public void Start(TimeSpan? after = null)
    {
        Stop();
        var timer = _timer = DispatcherQueue.GetForCurrentThread().CreateTimer();
        (timer.Interval, timer.IsRepeating) = (after ?? every, !once);
        timer.Tick += Tick;
        timer.Start();
    }

    public void Stop()
    {
        if (_timer is not { } timer) return;
        _timer = null;
        timer.Stop();
        timer.Tick -= Tick;
    }

    private void Tick(DispatcherQueueTimer sender, object e)
    {
        // One that was stopped as it was about to call.
        if (sender != _timer) return;
        if (once) Stop();
        call();
    }
}
