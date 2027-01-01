using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.Windows.AppLifecycle;
using Rivulet.Control;

namespace Rivulet.App;

public sealed partial class App : Application
{
    private readonly Options _options;
    private Resident? _resident;

    public App(Options options)
    {
        _options = options;
        InitializeComponent();
        // Without a window the app is still the icon in the notification area.
        DispatcherShutdownMode = DispatcherShutdownMode.OnExplicitShutdown;
        UnhandledException += (_, e) => Crash.Write(e.Exception);
    }

    protected override void OnLaunched(LaunchActivatedEventArgs e)
    {
        // The controls' own accent is the table's, not the desktop's.
        Resources["SystemAccentColor"] = Theme.Accent.Light;
        Resources["SystemAccentColorDark1"] = Theme.Accent.Light;
        Resources["SystemAccentColorLight2"] = Theme.Accent.Dark;
        Resources["SystemAccentColorDark2"] = Resources["SystemAccentColorDark3"] = Theme.AccentText.Light;
        Resources["SystemAccentColorLight3"] = Theme.AccentText.Dark;
        var preferences = _options.Sample ? new Preferences(Theme.PresetBlue.Color.Rgb()) : Preferences.Load(Path.Combine(Preferences.Folder, "app.json"), Theme.PresetBlue.Color.Rgb());
        if (_options.Sample && _options.Language is "zh" or "ru" or "en") preferences.Language = _options.Language;
        L.Start(L.Resolve(preferences.Language, Windows.System.UserProfile.GlobalizationPreferences.Languages));
        IKernelConnection connection;
        IServiceHost host;
        ICommandHost command;
        IFirstReader reader;
        IShare share;
        if (_options.Sample)
        {
            var kernel = new SampleKernel(_options.Scene);
            (connection, host) = (kernel, new SampleService(kernel, SampleKernel.Installed(_options.Scene), _options.Scene == SampleKernel.Absent));
            (command, reader, share) = (new SampleCommand(host), new SampleFirstReader(), new SampleShare());
        }
        else
        {
            // Looking for a pipe costs nothing, so a kernel that comes back is found soon.
            var pipe = new PipeTransport(_options.Pipe);
            (connection, host) = (new RpcConnection(pipe, RpcConnection.Settings.Default with { RetryMax = TimeSpan.FromSeconds(3) }), new WindowsService(pipe));
            (command, reader, share) = (new CommandHost(), new KernelFirstReader(), new KernelShare(Environment.MachineName));
        }
        var store = new KernelStore(connection, _options.Sample ? null : NetworkProfile.Read);
        var service = new ServiceModel(store, host);
        var first = new FirstRun(store, service, reader, preferences.Begun, () =>
        {
            preferences.Begun = true;
            preferences.Save();
        }, share);
        var nearby = new NearbyModel(store, first, share);
        _resident = new(store, service, new(service, command), first, share, nearby, preferences, _options);
        // The button of a notification does its work without the window.
        if (!_options.Hidden && !_resident.Pressed) _resident.Show();
        store.Start();
        var queue = DispatcherQueue.GetForCurrentThread();
        if (_options.Sample) return;
        NetworkProfile.Watch(store, queue);
        AppInstance.GetCurrent().Activated += (_, e) =>
        {
            var asked = Options.Parse(e.Data is Windows.ApplicationModel.Activation.ILaunchActivatedEventArgs { Arguments: { } line } ? Native.Arguments(line) : []);
            // Windows opened a second one at login: nobody asked for the window.
            if (asked.Hidden) return;
            queue.TryEnqueue(() =>
            {
                _resident.Show();
                if (asked.File is { } file) _resident.Import(file);
            });
        };
        // A proxy that runs is seen to run: from now on the icon is there after a login too.
        first.Running += () => Startup.TryOn();
        Startup.Adopt();
    }
}

/// <summary>The last failure nothing caught, beside the preferences.</summary>
public static class Crash
{
    public static void Write(Exception e)
    {
        try
        {
            Directory.CreateDirectory(Preferences.Folder);
            File.WriteAllText(Path.Combine(Preferences.Folder, "app-crash.txt"), $"{DateTime.Now:O}\n{e}\n");
        }
        catch (IOException)
        {
            // Nothing is left to tell.
        }
    }
}
