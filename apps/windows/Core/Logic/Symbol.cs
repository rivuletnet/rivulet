namespace Rivulet;

/// <summary>
/// An icon: a character of the system's icon font, or an outline on a 24-unit square. These are
/// for what a control does; what an object looks like is in <see cref="Signs"/>.
/// </summary>
/// <param name="Loose">Drawn with room around it, as every Rivulet client draws it.</param>
public sealed record Symbol(string? Font, string? Outline = null, double Stroke = 1.5, bool Loose = false)
{
    public static readonly Symbol
        Down = new("\uE74B"), Up = new("\uE74A"), Right = new("\uE76C"), Expand = new("\uE70D"), Back = new("\uE72B"), Open = new("\uE8A7"),
        History = new("\uE81C"), Stop = new("\uE978"), Play = new("\uF5B0"), Link = new("\uE71B"), Share = new("\uEB05"),
        Unknown = new("\uE9CE"), Warning = new("\uE7BA"), WarningFilled = new("\uE814"), List = new("\uE8FD"),
        Search = new("\uE721"), Add = new("\uE710"), Remove = new("\uE738"), Delete = new("\uE74D"),
        More = new("\uE712"), Copy = new("\uE8C8"), Check = new("\uE73E"), Pause = new("\uE769"), Close = new("\uE711"), Refresh = new("\uE72C"),
        Speed = new("\uEC4A"), Sort = new("\uE8CB"), Folder = new("\uE8B7"), Edit = new("\uE70F"), Import = new("\uE8B5"), Download = new("\uE896"), Star = new("\uE734"),
        Info = new("\uE946"), Pin = new("\uE718"), Save = new("\uE74E"), Filter = new("\uE71C"), Clock = new("\uE823"),
        Bolt = new("\uE945"), Administrator = new("\uE7EF"), Rename = new("\uE8AC"), Lines = new("\uE8E4"), ErrorFilled = new("\uEB90"), Error = new("\uEA39"),
        Person = new("\uE77B"), Terminal = new("\uE756"), QrCode = new("\uED14"), Keyboard = new("\uE765"), Send = new("\uE72D"), Done = new("\uEC61"),
        Unlock = new("\uE785"), Undo = new("\uE7A7"), Sidebar = new("\uE700");

    public static readonly Symbol NotificationsOff = new(null, "M3,3 L21,21 M8,4.7 Q9.6,3 12,3 C16,3 18,6 18,10 L18,13 M6,8 L6,12 Q6,15 3.5,17 L17,17 M10,20 Q12,23 14,20 M12,1 L12,3", 1.8);

    /// <summary>Sends connections another way.</summary>
    public static readonly Symbol Reroute = new(null, "M7,22.8 L7,7 M7,18.4 C7,13.2 17.4,16.4 17.4,10.4 " + Head(7, 5.4, -1) + Head(17.4, 9.6, -1));

    /// <summary>What nothing above it took.</summary>
    public static readonly Symbol Rest = new(null, "M5,4 L5,11 A4,4 0 0 0 9,15 L19.5,15 M14.5,10 L19.5,15 L14.5,20", 2);

    /// <summary>Opens a window of its own. For the size of a small text.</summary>
    public static readonly Symbol Outward = new(null, "M5,19 L19,5 M8,5 L19,5 L19,16", 2.8);

    /// <summary>How large it is to be to look as large as a character of the font.</summary>
    public double Beside(double size) => Loose ? size + 2 : size;

    // Parts of outlines

    internal static string Circle(double x, double y, double r) =>
        FormattableString.Invariant($"M{x - r},{y} A{r},{r} 0 1 1 {x + r},{y} A{r},{r} 0 1 1 {x - r},{y} Z ");

    internal static string Box(double x, double y, double w, double h, double r = 2) =>
        FormattableString.Invariant($"M{x + r},{y} L{x + w - r},{y} A{r},{r} 0 0 1 {x + w},{y + r} L{x + w},{y + h - r} A{r},{r} 0 0 1 {x + w - r},{y + h} L{x + r},{y + h} A{r},{r} 0 0 1 {x},{y + h - r} L{x},{y + r} A{r},{r} 0 0 1 {x + r},{y} Z ");

    /// <summary>The filled head of an arrow, from the middle of its foot down (1) or up (-1).</summary>
    internal static string Head(double x, double y, int down) =>
        FormattableString.Invariant($"M{x - 2.6},{y} L{x + 2.6},{y} L{x},{y + 3.8 * down} Z M{x - 1.2},{y + 0.9 * down} L{x + 1.2},{y + 0.9 * down} L{x},{y + 2.4 * down} Z ");

    /// <summary>One wave of the mark, scaled to the square's width.</summary>
    internal static string Wave(double y)
    {
        string P(double x, double dy) => FormattableString.Invariant($"{2 + (x - 5) * 20 / 14:0.##},{y + dy * 20 / 14:0.##}");
        return $"M{P(5, 0)} C{P(6.85, -1.22)} {P(8.28, .77)} {P(10.15, .77)} C{P(12.2, .77)} {P(13.5, -1.1)} {P(15.6, -1.1)} C{P(16.87, -1.1)} {P(18, -.52)} {P(19, 0)} ";
    }
}
