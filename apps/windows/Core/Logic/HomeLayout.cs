namespace Rivulet;

/// <summary>
/// The home page's measures from the size it has: whole rows first, then spare height to the
/// chart. The figures are the macOS client's (`OverviewLayout`).
/// </summary>
public readonly record struct HomeLayout
{
    public const double MaxWidth = 1120;
    /// <summary>The figures above the chart (56), the gap and the axis under it.</summary>
    public const double ReadoutHeight = 84;

    public double Inset { get; }
    public double Columns { get; }
    public double Top { get; }
    public double Chart { get; }
    public double Gap { get; }
    public double Row { get; }
    public double Heading { get; }
    public double Footer { get; }
    public double Summary { get; }
    public int RowLimit { get; }
    public bool Narrow { get; }
    public double Padding { get; }
    public double PanelHeight { get; }
    public double PanelInset => Math.Min(20, Math.Round(Inset * 0.67));
    public double ContentInset => Narrow ? 12 : 16;

    public HomeLayout(double width, double h)
    {
        double t = Math.Clamp((h - 487) / 140, 0, 1), small = Math.Clamp((487 - h) / 45, 0, 1), expansion = Math.Clamp((h - 500) / 126, 0, 1);
        Inset = Math.Clamp(Math.Round(Math.Min(width, MaxWidth) / 27), 20, 38);
        Columns = Math.Round(Inset * 1.7);
        Top = Math.Round(16 + t * 10 - small * 5);
        Gap = Math.Round(9 + 4 * expansion);
        Padding = Math.Round(10 + 6 * expansion);
        Footer = Math.Round(42 + 10 * expansion);
        Summary = Math.Round(41 + t * 10 - small * 4);
        Heading = Math.Round(33 + 10 * expansion);
        RowLimit = 4 + Math.Min(4, (int)(Math.Max(0, h - 629) / 55));
        Narrow = width < 744;
        double tail = Math.Round(5 + 5 * expansion);
        double available = h - (Top + ReadoutHeight + Summary + Padding * 2 + Gap + Footer + Heading + tail);
        Chart = Math.Clamp(Math.Round(available - RowLimit * (43 + 7.5 * t)), 44, 180);
        Row = Math.Clamp((available - Chart) / RowLimit, 38, 58);
        PanelHeight = Heading + RowLimit * Row + tail;
    }
}
