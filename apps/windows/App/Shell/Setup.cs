namespace Rivulet.App;

/// <summary>
/// The app's part in being installed. The installer, an administrator by then, starts it with
/// <see cref="Switch"/> and where to write what went wrong. Taking the app off the computer
/// is the installer's alone (<c>installer/Rivulet.iss</c>), so that it works without the app.
/// </summary>
public static class Setup
{
    public const string Switch = "--setup";

    /// <returns>The program's exit code.</returns>
    public static int Run(string report)
    {
        string? error;
        try
        {
            // A service the user stopped is replaced and stays stopped.
            bool stopped = ServiceManager.Phase() == ServicePhase.Stopped;
            error = Elevated.Do(new(ServiceVerb.Install)).Error;
            if (error is null && stopped) ServiceManager.Stop(TimeSpan.FromSeconds(60));
        }
        catch (Exception e)
        {
            error = e.Message;
        }
        if (error is null) return 0;
        File.WriteAllText(report, error);
        return 1;
    }
}
