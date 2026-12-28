namespace Rivulet;

/// <summary>
/// Whether a list goes along with what comes at one of its ends. It does while it stands there;
/// from the moment the user scrolls away it stays where they put it, until they bring it back.
/// </summary>
/// <param name="end">The new rows come at the end, not at the start.</param>
public sealed class ListFollow(bool end)
{
    /// <summary>Less than this from its end, in pixels, a list stands there.</summary>
    private const double Near = 1;

    private double? _placed;

    public bool On { get; private set; } = true;

    /// <summary>The program scrolled the list, or its rows moved it: what is told of that place is not the user's doing.</summary>
    public void Placed(double offset) => _placed = offset;

    /// <summary>The list goes to a place.</summary>
    /// <param name="offset">Where it will stand.</param>
    /// <param name="most">The furthest it can go; a list that fits has nowhere to go and says nothing.</param>
    /// <param name="arrived">It stands there now.</param>
    /// <returns>Whether that changed anything.</returns>
    public bool Moved(double offset, double most, bool arrived)
    {
        if (most <= 0 || _placed is { } placed && Math.Abs(placed - offset) < Near) return false;
        _placed = null;
        bool there = (end ? most - offset : offset) < Near;
        return there ? arrived && Set(true) : Set(false);
    }

    /// <summary>The user reads something of it, or asked for the newest.</summary>
    public bool Set(bool on)
    {
        if (On == on) return false;
        On = on;
        return true;
    }
}
