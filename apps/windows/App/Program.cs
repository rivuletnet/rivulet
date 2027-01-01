using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.Windows.AppLifecycle;

namespace Rivulet.App;

public static class Program
{
    [STAThread]
    public static int Main(string[] args)
    {
        if (args is [Elevated.Switch or Setup.Switch, _, var language])
        {
            L.Start(L.Resolve(language, []));
            args = args[..2];
        }
        if (args is [Elevated.Switch, var pipe])
        {
            Elevated.Serve(pipe);
            return 0;
        }
        if (args is [Setup.Switch, var report]) return Setup.Run(report);
        WinRT.ComWrappersSupport.InitializeComWrappers();
        if (args is [Toasts.ForgetSwitch])
        {
            Toasts.Forget();
            return 0;
        }
        var options = Options.Parse(args);
        Toasts.Name(options.Sample);
        if (!options.Sample)
        {
            // One app per user: a second start shows the first one's window.
            var first = AppInstance.FindOrRegisterForKey("Rivulet");
            if (!first.IsCurrent)
            {
                var activation = AppInstance.GetCurrent().GetActivatedEventArgs();
                Task.Run(async () => await first.RedirectActivationToAsync(activation)).Wait();
                return 0;
            }
        }
        Application.Start(start =>
        {
            SynchronizationContext.SetSynchronizationContext(new UiContext(DispatcherQueue.GetForCurrentThread()));
            new App(options);
        });
        return 0;
    }
}

/// <summary>
/// Goes on with the UI's work after an `await`. What fails there ends the app without
/// `UnhandledException`, so it is written down here.
/// </summary>
public sealed class UiContext(DispatcherQueue queue) : SynchronizationContext
{
    public override void Post(SendOrPostCallback d, object? state) => queue.TryEnqueue(() =>
    {
        try
        {
            d(state);
        }
        catch (Exception e)
        {
            Crash.Write(e);
            throw;
        }
    });

    public override SynchronizationContext CreateCopy() => new UiContext(queue);
}
