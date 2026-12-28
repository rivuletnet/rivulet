using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;

namespace Rivulet.App;

/// <summary>
/// A part that Windows would keep, with the page it is on, when nobody shows it any more: a
/// list and the row chosen in it hold each other, and it does not see that nothing else does.
/// </summary>
public interface IEnding
{
    /// <summary>It is not shown again.</summary>
    void End();
}

/// <summary>What a window hears from the parts of the app that outlast it. It is told nothing any more once the window goes, and nothing holds it then.</summary>
public sealed class Lifetime
{
    private readonly List<Action> _ends = [];

    /// <param name="hear">What is done when the event comes.</param>
    public void Hears<T>(T hear, Action<T> join, Action<T> leave)
    {
        join(hear);
        _ends.Add(() => leave(hear));
    }

    /// <summary>Done when the window goes.</summary>
    public void Ends(Action end) => _ends.Add(end);

    public void End()
    {
        foreach (var end in _ends) end();
        _ends.Clear();
    }

    /// <summary>Ends all there is of that kind in what is not shown again.</summary>
    public static void End(DependencyObject root)
    {
        (root as IEnding)?.End();
        for (int i = 0; i < VisualTreeHelper.GetChildrenCount(root); i++) End(VisualTreeHelper.GetChild(root, i));
    }
}
