using System.Globalization;
using System.Text.Json;

namespace Rivulet.Tests;

public class WashTests
{
    private sealed record Preset(string Color, string Name);
    private sealed record Case(string Color, double Strength, bool Dark, double Reach, Dictionary<string, string> Colors);
    private sealed record Stop(double Position, double Strength);
    private sealed record Slider(Stop[] DraggedTo, Stop[] ShownAt);
    private sealed record Shared(Preset[] Presets, Slider Slider, Case[] Cases);

    private static readonly Shared Sample = JsonSerializer.Deserialize<Shared>(File.ReadAllBytes(Path.Combine(AppContext.BaseDirectory, "wash", "wash.json")), JsonSerializerOptions.Web)!;
    private static readonly uint Home = WashChoice.Parse(Sample.Presets[0].Color)!.Value;

    /// <summary>`#498ce0 5.5%`; what lies on Mica is translucent, so the others are not computed here.</summary>
    private static (uint Color, double Opacity)? Translucent(string text) =>
        text.Split(' ') is [var color, var opacity] ? (WashChoice.Parse(color)!.Value, double.Parse(opacity.TrimEnd('%'), CultureInfo.InvariantCulture) / 100) : null;

    [Fact]
    public void MatchesTheSharedSample()
    {
        int checks = 0;
        foreach (bool dark in new[] { false, true })
        {
            // In the first color at the usual strength the colors are the table's own.
            var table = Sample.Cases.Single(c => c.Dark == dark && c.Color == Sample.Presets[0].Color && c.Strength == WashChoice.Usual).Colors;
            foreach (var expected in Sample.Cases.Where(c => c.Dark == dark))
            {
                var choice = new WashChoice(WashChoice.Parse(expected.Color)!.Value, expected.Strength);
                Assert.Equal(expected.Reach, choice.Reach, 9);
                foreach (var (name, text) in expected.Colors)
                {
                    if (Translucent(text) is not { } result || Translucent(table[name]) is not { } own) continue;
                    var turned = choice.Turn(own.Color, own.Opacity, Home);
                    Assert.Equal((name, expected.Color, expected.Strength, result.Color), (name, expected.Color, expected.Strength, turned.Color));
                    Assert.Equal(result.Opacity, turned.Opacity, 6);
                    checks++;
                }
            }
        }
        Assert.Equal(Sample.Cases.Length * 6, checks);
    }

    [Theory]
    [InlineData("#0a0b0c", 0x0a0b0cu)]
    [InlineData("#nonsense", null)]
    [InlineData("#zzzzzz", null)]
    [InlineData(null, null)]
    public void ReadsAColorAsItWritesIt(string? text, uint? color)
    {
        Assert.Equal(color, WashChoice.Parse(text));
        if (color is { } kept) Assert.Equal(text, new WashChoice(kept, 1).Hex);
    }

    [Fact]
    public void TheSliderIsTheOneEveryClientHas()
    {
        Assert.NotEmpty(Sample.Slider.DraggedTo);
        Assert.NotEmpty(Sample.Slider.ShownAt);
        Assert.All(Sample.Slider.DraggedTo, s => Assert.Equal(s.Strength, WashScale.Snap(s.Position), 0.00006));
        Assert.All(Sample.Slider.ShownAt, s => Assert.Equal(s.Position, WashChoice.Allowed(s.Strength), 0.00006));
        // The name under a stop is bold only when the strength is that stop to the last bit.
        Assert.All(WashScale.Stops, stop => Assert.Equal(stop, WashScale.Snap(stop)));
        Assert.Equal([0, 0.2, 0.2, 1, 1], new[] { -1, 0.04, 0.2, 1, 7 }.Select(WashChoice.Allowed));
    }

    [Fact]
    public void AStrengthIsReadOutByItsNameOrInPercent() =>
        Assert.Equal(["关", "最弱", "35%", "50%", "最强"], new[] { 0, 0.2, 0.35, 0.5, 1 }.Select(WashScale.Said));

    [Fact]
    public void TheArrowsReachEveryStopBothWays()
    {
        foreach (double by in new[] { 0.05, -0.05 })
        {
            double strength = by > 0 ? 0 : 1;
            List<double> met = [strength];
            while (met.Count < 100 && strength != (by > 0 ? 1 : 0)) met.Add(strength = WashScale.Step(strength, by));
            Assert.All(WashScale.Stops, stop => Assert.Contains(stop, met));
            // A step never lands where a drag would not stay.
            Assert.All(met, s => Assert.True(s == 0 || s >= WashScale.Weakest));
        }
    }
}
