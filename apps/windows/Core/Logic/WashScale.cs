namespace Rivulet;

/// <summary>
/// The strengths the gradient's slider can stand at, from 0 to 1. Nothing lies between none and
/// the weakest.
/// </summary>
public static class WashScale
{
    public const double Weakest = 0.2;
    private const double Near = 0.025, Same = 1e-6;

    /// <summary>The strengths that hold on to what comes near.</summary>
    public static readonly double[] Stops = [0, Weakest, WashChoice.Usual, 1];

    /// <summary>What a stop is called; null for the usual strength, and for any between the stops.</summary>
    public static string? Name(double strength) => strength switch { 0 => Words.Word("switch.off"), Weakest => Words.Word("strength.weakest"), 1 => Words.Word("strength.strongest"), _ => null };

    /// <summary>A strength in words: `最弱`, `50%`.</summary>
    public static string Said(double strength) => Name(strength) ?? Format.Percent(strength);

    /// <summary>The strength a drag to this one ends at.</summary>
    public static double Snap(double strength) => strength < Weakest / 2 ? 0 : AtStop(WashChoice.Allowed(strength), Near);

    /// <summary>The strength a step away, or the stop on the way to it.</summary>
    public static double Step(double strength, double by)
    {
        double next = by > 0
            ? strength < Weakest - Same ? Weakest : Math.Min(Stops.Where(s => s > strength + Same).DefaultIfEmpty(1).Min(), strength + by)
            : strength <= Weakest + Same ? 0 : Math.Max(Stops.Where(s => s < strength - Same).DefaultIfEmpty(0).Max(), strength + by);
        return AtStop(next, Same);
    }

    private static double AtStop(double strength, double within)
    {
        foreach (double stop in Stops)
            if (Math.Abs(strength - stop) <= within + 1e-9) return stop;
        return strength;
    }
}
