using Rivulet.Control;

namespace Rivulet;

/// <summary>What only the home page shows: traffic history, the kernel's figures and its insight. It lives while the page shows.</summary>
public sealed class HomeModel(KernelStore store) : IDisposable
{
    /// <summary>The insight's figures move over minutes; the kernel's conclusions a little faster.</summary>
    private const int InsightEverySeconds = 5;

    private IReadOnlyList<TrafficPoint> _minutes = [], _quarters = [];
    private InsightOutbounds? _outbounds;
    private InsightServices? _services;
    private IReadOnlyList<Conclusion> _conclusions = [];
    private int _ticks;
    /// <summary><see cref="KernelStore.Turns"/> when the insight was last read for it.</summary>
    private int _turns;
    private int _historyRead, _insightRead;
    private Task _seconds = Task.CompletedTask;

    /// <summary>The history, figures or insight were read again.</summary>
    public event Action? Changed;
    /// <summary>A second arrived or the history was read again.</summary>
    public event Action? TrafficChanged;
    public event Action<IReadOnlyList<Conclusion>>? Reported;

    public Stats? Stats { get; private set; }
    /// <summary>The figures were asked for once, so there is all there can be to show.</summary>
    public bool Ready { get; private set; }
    /// <summary>The page was opened again and what it shows is being read: what it showed last stands until then.</summary>
    public bool Reading { get; private set; }

    public void Open()
    {
        _ticks = 0;
        store.Ticked += Tick;
        store.Reopened += Reload;
        store.Changed += Turned;
        _turns = store.Turns;
        _seconds = store.ShowTraffic("home", true);
        Reading = store.Status.IsOpen;
        Reload();
    }

    public void Dispose()
    {
        _historyRead++;
        _insightRead++;
        store.Ticked -= Tick;
        store.Reopened -= Reload;
        store.Changed -= Turned;
        _ = store.ShowTraffic("home", false);
    }

    private async void Reload()
    {
        if (!store.Status.IsOpen) return;
        int read = ++_historyRead;
        // A day and a bit covers local midnight across daylight saving.
        ulong since = Clock.Now - 26 * 60 * Traffic.MinuteMs;
        var minutes = store.Try(Methods.TrafficHistory, new TrafficQuery { Resolution = TrafficResolution.Minute });
        var quarters = store.Try(Methods.TrafficHistory, new TrafficQuery { Resolution = TrafficResolution.QuarterHour, SinceMs = since });
        await Task.WhenAll(minutes, quarters, LoadInsight(), _seconds);
        if (read != _historyRead) return;
        _minutes = (await minutes)?.Points ?? _minutes;
        _quarters = (await quarters)?.Points ?? _quarters;
        (Ready, Reading) = (true, false);
        TrafficChanged?.Invoke();
        Changed?.Invoke();
    }

    private async Task<bool> LoadInsight()
    {
        int read = ++_insightRead;
        var stats = store.Try(Methods.StatsGet);
        var outbounds = store.Try(Methods.InsightOutbounds, new InsightOutboundsQuery());
        var services = store.Try(Methods.InsightServices, new InsightServicesQuery());
        var conclusions = store.Try(Methods.ConclusionsList, new ConclusionsQuery());
        await Task.WhenAll(stats, outbounds, services, conclusions);
        if (read != _insightRead) return false;
        Stats = await stats ?? Stats;
        _outbounds = await outbounds ?? _outbounds;
        _services = await services ?? _services;
        if (await conclusions is { } report)
        {
            _conclusions = report;
            Reported?.Invoke(report);
        }
        return true;
    }

    /// <summary>Connections may go another way now, and with them the sites on the page.</summary>
    private async void Turned()
    {
        if (_turns == store.Turns) return;
        _turns = store.Turns;
        if (await LoadInsight()) Changed?.Invoke();
    }

    private async void Tick(TrafficPoint second)
    {
        _minutes = Traffic.Accumulate(_minutes, second, Traffic.MinuteMs, 60 * Traffic.MinuteMs);
        _quarters = Traffic.Accumulate(_quarters, second, Traffic.QuarterMs, 48 * 60 * Traffic.MinuteMs);
        if (!Reading) TrafficChanged?.Invoke();
        if (++_ticks % InsightEverySeconds != 0) return;
        if (await LoadInsight()) Changed?.Invoke();
    }

    public RatePoint? Current => store.Seconds.Count == 0 ? null : store.Current;

    public IReadOnlyList<RatePoint> Rates(TrafficRange range)
    {
        ulong now = Clock.Now;
        return range switch
        {
            TrafficRange.Minute => [.. store.Seconds.Select(p => Traffic.Rate(p, now))],
            TrafficRange.Hour => [.. _minutes.Select(p => Traffic.Rate(p, now))],
            _ => Traffic.HourlyToday(_quarters, now),
        };
    }

    /// <summary>The fastest second in the range.</summary>
    public (double Down, double Up) Peak(TrafficRange range) => Traffic.Peak(range switch
    {
        TrafficRange.Minute => store.Seconds,
        TrafficRange.Hour => _minutes.Where(p => p.TimeMs + 60 * Traffic.MinuteMs > Clock.Now),
        _ => _quarters.Where(p => p.TimeMs >= Traffic.Midnight(Clock.Now)),
    });

    /// <summary>The minute that starts at `ms`, with its bytes and its fastest second.</summary>
    public TrafficPoint? Minute(ulong ms) => _minutes.LastOrDefault(p => p.TimeMs == ms);

    /// <summary>The connections open now, without the kernel's own; null before they were counted.</summary>
    public ulong? Active => Stats is { } s ? s.ActiveFlows - s.OwnFlows : null;

    /// <summary>Those by how they leave: `按出口 代理 22 · 直连 9`.</summary>
    public string ActiveCaption => Input.ActiveCaption(Stats?.Outbounds ?? []);

    public (ulong Down, ulong Up) Today => Traffic.TodayTotals(_quarters, Clock.Now);
    public TrafficClasses TodayClasses => Traffic.TodayClasses(_quarters, Clock.Now);

    /// <summary>What the panels list while the pointer is over them, which then keeps its place.</summary>
    public IReadOnlyList<string> Held { get; set; } = [];

    public HomeReadings Readings(int count) => HomeReadings.Of(Input, count, Held);

    private HomeInput Input => new()
    {
        Info = store.Info, Runtime = store.Runtime, Latency = store.Latencies, Roles = store.Summary.Roles, Conclusions = _conclusions,
        NetworkName = store.NetworkName, Outbounds = _outbounds, Services = _services, Now = Clock.Now,
    };
}
