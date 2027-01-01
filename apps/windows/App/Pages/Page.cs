using Microsoft.UI.Xaml.Controls;
using Microsoft.Windows.AppNotifications;

namespace Rivulet.App;

/// <summary>Says for a moment what was just done: the words, and the button of a way back and what it does, where there is one. With the configuration it says is in use, only for as long as that is so.</summary>
public delegate void Saying(string text, string? action, Action? act, string? about = null);

/// <summary>What pages use of the app around them.</summary>
public sealed record AppContext(KernelStore Store, ServiceModel Service, CommandModel Command, EndpointsModel Endpoints, SiteIcons Icons, Preferences Preferences)
{
    /// <summary>Goes to a page, handing it something to show. The insight has a window of its own.</summary>
    public required Action<PageKind, object?> Go { get; init; }
    /// <summary>Goes to a page of a configuration that is not in use, by its name.</summary>
    public required Action<string, PageKind, object?> Visit { get; init; }
    /// <summary>First use, which has the window until it is over.</summary>
    public required FirstRun First { get; init; }
    public required IShare Share { get; init; }
    /// <summary>This computer among the devices nearby.</summary>
    public required NearbyModel Nearby { get; init; }
    /// <summary>The app's own newer version.</summary>
    public required SoftwareUpdate Update { get; init; }
    /// <summary>Shows what changed in it, and puts it in place from there.</summary>
    public required Action ShowUpdate { get; init; }
    /// <summary>Shows what an agent changed, by the number the kernel gave it.</summary>
    public required Action<ulong> ShowChange { get; init; }
    public required Saying Say { get; init; }
    /// <summary>What Windows allows, when it can tell.</summary>
    public required Func<AppNotificationSetting?> NoticeSetting { get; init; }
    /// <summary>Shows the preferences' look.</summary>
    public required Action Repaint { get; init; }
    /// <summary>What is in the title bar's clock, and what the user has seen of it.</summary>
    public required ActivityModel Activity { get; init; }
    public required TaildropModel Files { get; init; }
    /// <summary>That of the window it is for.</summary>
    public required Lifetime Life { get; init; }
}

/// <summary>A page of a window. It is made once, and reads and listens only between <see cref="Enter"/> and <see cref="Exit"/>.</summary>
public abstract partial class Page(AppContext app) : Grid
{
    protected AppContext App { get; } = app;
    protected KernelStore Store => App.Store;

    private Ticker? _minute;

    /// <summary>It comes in sight.</summary>
    public void Enter(object? target)
    {
        Open(target);
        (_minute ??= new(TimeSpan.FromMinutes(1), Age)).Start();
    }

    /// <summary>It goes out of sight.</summary>
    public void Exit()
    {
        _minute?.Stop();
        Close();
    }

    protected abstract void Open(object? target);
    protected abstract void Close();

    /// <summary>Another minute that it shows: what says how long ago something was is written anew.</summary>
    protected virtual void Age() { }

    /// <summary>Has the page out of sight until all of it was read, for it to come at once.</summary>
    protected void Stand(bool ready) => (Opacity, IsHitTestVisible) = (ready ? 1 : 0, ready);

    /// <summary>What opens the page at the part that shows now.</summary>
    public virtual object? Spot => null;

    /// <summary>Whether it would lose something changed and not saved.</summary>
    public virtual bool Holds => false;

    /// <summary>Whether something changed and not saved stays here while other pages show: only the end of the app would lose it.</summary>
    public virtual bool Keeps => false;

    /// <summary>Asks what becomes of that. Whether the page can be left then.</summary>
    public virtual Task<bool> Leave() => Task.FromResult(true);

    /// <summary>How much of its right side a panel takes, over which nothing else is to come.</summary>
    public virtual double Aside => 0;
    /// <summary>The panel came, went or is another width.</summary>
    public event Action? Shifted;
    protected void Shift() => Shifted?.Invoke();

    /// <summary>Ctrl+Z, outside of a text.</summary>
    public virtual bool CanUndo => false;
    public virtual void Undo() { }

    /// <summary>Ctrl+F: the page's search field, when it has one.</summary>
    public virtual void Find() { }
}
