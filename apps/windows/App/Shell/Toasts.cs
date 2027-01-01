using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using Microsoft.UI.Dispatching;
using Microsoft.Windows.AppLifecycle;
using Microsoft.Windows.AppNotifications;
using Microsoft.Windows.AppNotifications.Builder;
using Windows.Data.Xml.Dom;
using Windows.UI.Notifications;

namespace Rivulet.App;

public enum NoticeClick { Open, Act, ConfirmRemoval }

/// <summary>
/// The app's notifications in Windows' own list. Windows keeps them for as long as the app
/// runs: without it nobody would take one back when what it says no longer holds. The reminders
/// it is asked for ahead come all the same.
/// </summary>
public sealed partial class Toasts : IDisposable
{
    /// <summary>What Windows knows the app by, wherever its files are.</summary>
    private const string Id = "Rivulet", SampleId = "Rivulet.Sample";
    /// <summary>The installer starts the app with this when it removes it.</summary>
    public const string ForgetSwitch = "--forget";
    private const string Aim = "aim", Press = "press";

    [LibraryImport("shell32.dll", StringMarshalling = StringMarshalling.Utf16)]
    private static partial int SetCurrentProcessExplicitAppUserModelID(string id);

    /// <summary>Names the process to Windows, before it has a window.</summary>
    public static void Name(bool sample) => Marshal.ThrowExceptionForHR(SetCurrentProcessExplicitAppUserModelID(sample ? SampleId : Id));

    private readonly DispatcherQueue _queue = DispatcherQueue.GetForCurrentThread();
    private readonly Action<NoticeAim, NoticeClick> _clicked;
    private readonly bool _sample;
    private readonly AppNotificationManager? _system;

    /// <summary>The button of a notification started the app.</summary>
    public bool Pressed { get; }

    /// <param name="clicked">A click on a notification, or on its button.</param>
    public Toasts(bool sample, Action<NoticeAim, NoticeClick> clicked)
    {
        (_sample, _clicked) = (sample, clicked);
        try
        {
            if (!AppNotificationManager.IsSupported()) return;
            var system = AppNotificationManager.Default;
            // Before registering, or Windows starts another copy of the app for a click.
            system.NotificationInvoked += (_, e) => _queue.TryEnqueue(() => Clicked(e));
            system.Register("Rivulet", new(Path.Combine(System.AppContext.BaseDirectory, "Assets", "Rivulet.ico")));
            _system = system;
            // The click that started the app, and what a copy that was ended left behind.
            var start = AppInstance.GetCurrent().GetActivatedEventArgs();
            if (start?.Kind == ExtendedActivationKind.AppNotification && start.Data is AppNotificationActivatedEventArgs click)
            {
                Pressed = click.Arguments.ContainsKey(Press);
                _queue.TryEnqueue(() => Clicked(click));
            }
            _ = system.RemoveAllAsync();
        }
        catch (Exception e)
        {
            // Without Windows' notifications the app tells as much under its clock.
            System.Diagnostics.Debug.WriteLine(e);
        }
    }

    /// <summary>The one that stays when the app is gone.</summary>
    public PostedNotice? Last { get; set; }

    public void Dispose()
    {
        if (_system is null) return;
        if (_sample) _system.UnregisterAll();
        else
        {
            _system.RemoveAllAsync().AsTask().Wait(TimeSpan.FromSeconds(1));
            if (Last is { } last) _system.Show(Toast(last, lasts: true));
            _system.Unregister();
        }
    }

    /// <summary>Read afresh when the user comes back from Settings. A failed registration or read says nothing about permission.</summary>
    public AppNotificationSetting? Setting
    {
        get
        {
            try { return AppNotificationManager.IsSupported() ? _system?.Setting : AppNotificationSetting.Unsupported; }
            catch (Exception e)
            {
                System.Diagnostics.Debug.WriteLine(e);
                return null;
            }
        }
    }

    private void Clicked(AppNotificationActivatedEventArgs e)
    {
        var aim = NoticeAim.Read(e.Arguments.TryGetValue(Aim, out string? value) ? value : null);
        e.Arguments.TryGetValue(Press, out string? press);
        _clicked(aim, press switch { "1" => NoticeClick.Act, "remove" => NoticeClick.ConfirmRemoval, _ => NoticeClick.Open });
    }

    // A tag has room for 64 characters, and names are of any length.
    private static string Tag(string id) => Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(id)).AsSpan(0, 16));

    // A refresh that was waiting for Windows must not resurrect a withdrawn toast.
    private readonly Dictionary<string, PostedNotice> _refreshing = [];

    public async void Tell(PostedNotice notice)
    {
        if (_system is null) return;
        try
        {
            // The user cleared it: a newer reading does not bring it back.
            _refreshing.Remove(notice.Id);
            if (!notice.News)
            {
                _refreshing[notice.Id] = notice;
                var active = await _system.GetAllAsync();
                if (!ReferenceEquals(_refreshing.GetValueOrDefault(notice.Id), notice)) return;
                _refreshing.Remove(notice.Id);
                if (!active.Any(n => n.Tag == Tag(notice.Id))) return;
            }
            _system.Show(Toast(notice));
        }
        catch (Exception e) when (e is COMException or UnauthorizedAccessException or InvalidOperationException)
        {
            if (ReferenceEquals(_refreshing.GetValueOrDefault(notice.Id), notice)) _refreshing.Remove(notice.Id);
            // The notification service or its permissions may have changed since registration.
            System.Diagnostics.Debug.WriteLine(e);
        }
    }

    /// <param name="lasts">It stays up for 25 seconds instead of 5: the app is not there to say it again.</param>
    private static AppNotification Toast(PostedNotice notice, bool lasts = false)
    {
        string aim = notice.Aim.Write();
        var toast = new AppNotificationBuilder().AddArgument(Aim, aim).AddText(notice.Title);
        if (notice.Body.Length > 0) toast.AddText(notice.Body);
        if (notice.Aim.Label is { } label)
        {
            var button = new AppNotificationButton(label).AddArgument(Aim, aim);
            if (!notice.Aim.Opens) button.AddArgument(Press, "1");
            toast.AddButton(button);
        }
        if (notice.Aim.Unwanted is not null) toast.AddButton(new AppNotificationButton(L.Get("NoLongerNeeded")).AddArgument(Aim, aim).AddArgument(Press, "remove"));
        if (!notice.Sound || !notice.Banner) toast.MuteAudio();
        if (lasts) toast.SetDuration(AppNotificationDuration.Long);
        var built = toast.BuildNotification();
        (built.Tag, built.ExpiresOnReboot, built.SuppressDisplay) = (Tag(notice.Id), true, !notice.Banner);
        return built;
    }

    /// <summary>Has Windows show these at their times, in place of what was scheduled before.</summary>
    public void Schedule(IReadOnlyList<Reminder> reminders)
    {
        if (_system is null) return;
        try
        {
            var system = ToastNotificationManager.CreateToastNotifier(_sample ? SampleId : Id);
            foreach (var old in system.GetScheduledToastNotifications()) system.RemoveFromSchedule(old);
            foreach (var r in reminders)
            {
                var words = new XmlDocument();
                words.LoadXml(Toast(r.Notice).Payload);
                system.AddToSchedule(new(words, DateTimeOffset.FromUnixTimeMilliseconds((long)r.AtMs)) { Tag = Tag(r.Notice.Id) });
            }
        }
        catch (Exception e) when (e is COMException or ArgumentException)
        {
            // Turned off in Windows, or past already: the kernel's item tells it once the app runs.
            System.Diagnostics.Debug.WriteLine(e);
        }
    }

    /// <summary>Takes back what the user was told, and what Windows was asked to tell: the app is being removed.</summary>
    public static void Forget()
    {
        try
        {
            var system = ToastNotificationManager.CreateToastNotifier(Id);
            foreach (var ahead in system.GetScheduledToastNotifications()) system.RemoveFromSchedule(ahead);
            ToastNotificationManager.History.Clear(Id);
        }
        catch (COMException e)
        {
            // This user never had any.
            System.Diagnostics.Debug.WriteLine(e);
        }
    }

    /// <summary>Takes a notification back when what it said no longer holds.</summary>
    public void Withdraw(string id)
    {
        _refreshing.Remove(id);
        _ = _system?.RemoveByTagAsync(Tag(id));
    }
}
