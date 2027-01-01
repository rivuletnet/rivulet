using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.Windows.System.Power;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>Where the main window was left, for the next one to open.</summary>
/// <param name="Target">What the page is to show.</param>
/// <param name="Stood">How far down everything on the page was that scrolls.</param>
public sealed record Whereabouts(PageKind Page, object? Target, IReadOnlyList<double> Stood);

/// <summary>
/// The app for as long as it runs: the icon in the notification area, the notifications, and
/// what the windows work with. A window is there from when it is first shown until a while
/// after it was closed.
/// </summary>
public sealed class Resident
{
    private readonly KernelStore _store;
    private readonly Preferences _preferences;
    private readonly Options _options;
    private readonly AppContext _app;
    private readonly InsightModel _looked;
    private readonly Tray _tray;
    private readonly Toasts _toasts;
    /// <summary>A window closed by mistake comes back at once; after this it is let go, and made again when it is wanted.</summary>
    private readonly Ticker _resting;
    private readonly DispatcherQueue _queue = DispatcherQueue.GetForCurrentThread();
    private MainWindow? _main;
    private InsightWindow? _insight;
    private Whereabouts _left;
    /// <summary>A shared configuration that was opened with the app and waits until it can be imported.</summary>
    private string? _file;

    public bool Quitting { get; private set; }
    public Preferences.Looks Look { get; private set; }
    public bool HasInsight => _insight?.Frame.IsOpen == true;
    public bool InsightInFront => _insight?.Frame.IsInFront == true;
    /// <summary>The button of a notification started the app, which needs no window for it.</summary>
    public bool Pressed => _toasts.Pressed;
    private bool InFront => _main?.Frame.IsInFront == true || InsightInFront;

    public Resident(KernelStore store, ServiceModel service, CommandModel command, FirstRun first, IShare share, NearbyModel nearby, Preferences preferences, Options options)
    {
        (_store, _preferences, _options, _file, Look) = (store, preferences, options, options.File, options.Look ?? preferences.Look);
        var endpoints = new EndpointsModel(store);
        if (options.Sample) preferences.TaildropSave = false;
        var files = new TaildropModel(store, preferences, TaildropShell.Downloads);
        endpoints.Changed += () =>
        {
            foreach (var t in endpoints.Tailnets) files.DirectoryMode(t.Name, t.Taildrop?.ToDirectory == true);
        };
        _app = new(store, service, command, endpoints, new(store), preferences)
        {
            Go = Go, Visit = (profile, page, target) => Main().Visit(profile, page, target), First = first, Share = share, Nearby = nearby, Activity = new(store), Files = files,
            Say = (text, action, act, about) => _main?.Say(text, action, act, about), ShowChange = ShowChange, ShowUpdate = ShowUpdate,
            Update = new(store, Pages.Version, preferences, Native.Run), NoticeSetting = () => _toasts?.Setting, Repaint = Repaint, Life = new(),
        };
        _looked = new(store);
        var page = options.Page ?? preferences.Page;
        _left = page == PageKind.Insight ? new(PageKind.Home, null, []) : new(page, options.Target, []);
        endpoints.LoginPage += Native.OpenLink;
        endpoints.Remember(preferences.JoiningTailscale, name =>
        {
            if (preferences.JoiningTailscale == name) return;
            preferences.JoiningTailscale = name;
            preferences.Save();
        });
        first.Changed += Import;
        store.Changed += Import;
        _resting = new(TimeSpan.FromSeconds(30), Release);
        _tray = new(store, Show, Leave, StopAndQuit);
        _toasts = new(options.Sample, Clicked);
        // With the window in front its page already says that the kernel is gone.
        var notifier = new Notifier(store, topic => preferences.Allows(topic) && topic switch
        {
            NoticeTopic.Disconnect => !service.IsMeantToRest && !InFront,
            _ => true,
        }, _toasts.Tell, _toasts.Withdraw, files)
        {
            ToldInApp = () => _main?.ShowsNotices == true,
            Known = item => item is AttentionItem.TailscaleNeedsLogin login && endpoints.LoginAsked(login.Data.Endpoint),
            Reminders = options.Sample ? null : new(preferences.Reminders, ahead =>
            {
                _toasts.Schedule(ahead);
                preferences.Save();
            }),
        };
        preferences.Allowed += notifier.FilesAllowed;
        preferences.Allowed += () => _ = notifier.Remind();
        notifier.Follow(_app.Update);
        _app.Update.CameBack += async () =>
        {
            while (_main is { IsFree: false }) await Task.Delay(300);
            ShowUpdate();
        };
        PowerManager.SystemSuspendStatusChanged += (_, _) =>
        {
            if (PowerManager.SystemSuspendStatus is SystemSuspendStatus.AutoResume or SystemSuspendStatus.ManualResume) _queue.TryEnqueue(notifier.Woke);
        };
        if (options is { Sample: true, Notice: true }) store.Reopened += () =>
        {
            foreach (var notice in Notifier.Sample(store)) _toasts.Tell(notice);
        };
        if (options.Page == PageKind.Insight) Go(PageKind.Insight, options.Target);
    }

    // The windows

    /// <summary>The main window, made when there is none; it is not in sight for that.</summary>
    private MainWindow Main() => _main ??= new(_app with { Life = new() }, this, _left, _options.Page == PageKind.Insight ? null : _options.Size);

    public void Show() => Main().Show();

    private void Go(PageKind page, object? target)
    {
        // A click finishes in the window it was made in, and would put that one back in front.
        if (page == PageKind.Insight) _queue.TryEnqueue(() => ShowInsight(target));
        else Main().Go(page, target);
    }

    /// <summary>The insight in its own window; the main one keeps its page.</summary>
    private void ShowInsight(object? target)
    {
        _insight ??= new(_app with { Life = new() }, this, _looked, _main?.AppWindow, _options.Page == PageKind.Insight ? _options.Size : null);
        _insight.Show(target);
    }

    private void Repaint()
    {
        Look = _preferences.Look;
        _main?.Frame.Dress(Look);
        _insight?.Frame.Dress(Look);
    }

    /// <summary>A window went out of sight.</summary>
    public void Closed()
    {
        // The last one went.
        if (!_preferences.KeepInTray && _main?.Frame.IsOpen != true && !HasInsight) Quit();
        else _resting.Start();
    }

    /// <summary>Lets go of the closed windows. One that still holds something of the user's stays, and is asked again later.</summary>
    private void Release()
    {
        if (_insight is { Frame.IsOpen: false } insight && insight.Release())
        {
            _insight = null;
            _looked.Connections.Forget();
        }
        if (_main is { Frame.IsOpen: false } main && main.Release() is { } left) (_main, _left) = (null, left);
        if (_main is null or { Frame.IsOpen: true } && _insight is null or { Frame.IsOpen: true }) _resting.Stop();
        if (_main is not null || _insight is not null) return;
        _app.Icons.Forget();
        AppIcon.Forget();
        // Nothing more is made from now on that would soon have the rest collected. This thread has to be free meanwhile: what the windows were made of goes on it, and only then what that held.
        Task.Run(async () =>
        {
            for (int round = 0; round < 2; round++)
            {
                await Task.Delay(1000);
                GC.Collect(2, GCCollectionMode.Aggressive, true, true);
                GC.WaitForPendingFinalizers();
            }
            GC.Collect(2, GCCollectionMode.Aggressive, true, true);
        });
    }

    // What comes from outside the windows

    /// <summary>What there is to see and do about a newer version.</summary>
    private void ShowUpdate()
    {
        // Out of the window a click on a notification brings, or of a flyout that is just closing.
        if (_main?.Frame.IsOpen != true) Show();
        Main().ShowUpdate(false);
    }

    /// <summary>What an agent changed, over the configuration's versions. One no longer listed leaves the versions alone.</summary>
    private void ShowChange(ulong id) => Main().ShowChange(id);

    /// <summary>A navigation button opens the same view as a click. Only actions can run without the window.</summary>
    private async void Clicked(NoticeAim aim, NoticeClick click)
    {
        if (aim is { Taildrop: { } arrival, About: { Kind: ConclusionObjectKind.Endpoint, Name: var endpoint } })
        {
            // An activation argument is never a path. A stale click still reaches the inbox.
            if (_app.Files.Files.FirstOrDefault(a => a.Id == arrival && a.File.Name == endpoint)?.Path is { } path &&
                await TaildropShell.Reveal(path)) return;
            Show();
            Go(PageKind.Tailscale, new TaildropTarget(endpoint, arrival));
            return;
        }
        if (click == NoticeClick.ConfirmRemoval && aim.Unwanted is { } name)
        {
            Show();
            Main().ConfirmRemoval(name);
            return;
        }
        if (click == NoticeClick.Act)
        {
            bool look = false;
            if (aim.Stop)
            {
                // It started the app, which was left on purpose: stopping is all that is wanted of it.
                if (!await _store.Opened(FirstRun.Wake) || !await _store.SetRunning(false)) Show();
                else if (_main?.Frame.InSight != true && !HasInsight) Quit();
                return;
            }
            if (aim.Viewer is { } viewer)
            {
                await _store.LetLook(viewer, false);
                if (_store.LinkError is null) return;
                Show();
                Go(PageKind.Settings, SettingsPage.DeviceTarget + viewer);
                return;
            }
            if (aim is { Undo: true, Change: { } id }) look = await _store.UndoAgent(id);
            else if (aim.Button is { } button && KernelButtons.For(_app, button, aim) is { } act) await act();
            if (look) ShowChange(aim.Change!.Value);
            if (look || _store.ActionError is not null) Show();
            return;
        }
        Show();
        if (aim.Update)
        {
            ShowUpdate();
            return;
        }
        if (aim.Change is { } change)
        {
            _store.SetError(null);
            ShowChange(change);
            return;
        }
        var (page, target) = Pages.For(aim, name => _app.Endpoints.All.FirstOrDefault(e => e.Name == name)?.Type);
        Go(page, target);
    }

    /// <summary>Opens a file that holds a configuration somebody shared.</summary>
    public void Import(string file)
    {
        _file = file;
        Import();
    }

    /// <summary>The guide takes it when it is there, else the page of the configurations, once that is known and no dialog is in the way.</summary>
    private async void Import()
    {
        if (_file is not { } file || !_app.First.Known || _app.First.Busy || !_app.First.Shown && !_store.Status.IsOpen) return;
        _file = null;
        while (_main?.IsFree != true) await Task.Delay(300);
        if (_app.First is { Shown: true, Step: not FirstStep.Use } first)
        {
            while (first.Step != FirstStep.Import) first.Back();
            await first.Read(new FirstSource.Picked(file));
        }
        else Go(PageKind.Config, new ConfigPage.ImportFile(file));
    }

    // The end

    private async void StopAndQuit()
    {
        if (_main?.Held is { } holding)
        {
            _main.Pass(holding, StopAndQuit);
            return;
        }
        // Still running: stay, and show why it did not stop.
        if (await _store.SetRunning(false)) Quit(); else Show();
    }

    /// <summary>退出: the proxy goes on. That is said the first time, when the icon that would show it goes.</summary>
    private void Leave()
    {
        if (_main?.Held is { } holding)
        {
            _main.Pass(holding, Leave);
            return;
        }
        if (!_preferences.ToldRunning && Notifier.StillRunning(_store) is { } notice)
        {
            _toasts.Last = notice;
            _preferences.ToldRunning = true;
        }
        Quit();
    }

    /// <summary>Ends the app for good, whatever closing the window means.</summary>
    public void Quit()
    {
        if (Quitting) return;
        Quitting = true;
        _resting.Stop();
        _insight?.End();
        _main?.End();
        _preferences.Save();
        _app.Nearby.End();
        _tray.Dispose();
        _toasts.Dispose();
        Application.Current.Exit();
    }
}
