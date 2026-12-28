using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Box = Microsoft.UI.Xaml.Controls.Control;

namespace Rivulet.App;

/// <summary>
/// Text an input method is still composing: until it is done a box holds half a syllable, which
/// is not to be looked for or saved, and no shortcut or Enter means what it otherwise does.
/// </summary>
public static class Composing
{
    private static Box? s_box;

    /// <summary>A box that lost the focus, or went away, composes no more.</summary>
    public static bool IsActive => s_box is { FocusState: not FocusState.Unfocused, IsLoaded: true };

    private static void Ended(Box box, Action? done)
    {
        if (s_box == box) s_box = null;
        // The text it leaves is in the box only after this.
        if (done is not null) box.DispatcherQueue.TryEnqueue(() => done());
    }

    /// <param name="done">Called once the text is final.</param>
    public static TextBox Watched(this TextBox box, Action? done = null)
    {
        box.TextCompositionStarted += (_, _) => s_box = box;
        box.TextCompositionEnded += (_, _) => Ended(box, done);
        return box;
    }

    public static void Watched(this RichEditBox box, Action done)
    {
        box.TextCompositionStarted += (_, _) => s_box = box;
        box.TextCompositionEnded += (_, _) => Ended(box, done);
    }
}
