using Rivulet.Control;

namespace Rivulet.Tests;

[Collection("clock")]
public class TrafficTests
{
    private static TrafficPoint Second(ulong t, ulong down = 100, ulong up = 10) => new() { TimeMs = t, IntervalMs = 1000, DownloadedBytes = down, UploadedBytes = up };

    [Fact]
    public void SecondsGatherIntoTheRunningMinute()
    {
        IReadOnlyList<TrafficPoint> minutes = [];
        for (ulong s = 0; s < 125; s++) minutes = Traffic.Accumulate(minutes, Second(s * 1000), Traffic.MinuteMs, 60 * Traffic.MinuteMs);
        Assert.Equal(3, minutes.Count);
        Assert.Equal(6000UL, minutes[0].DownloadedBytes);
        Assert.False(minutes[0].Partial);
        Assert.Equal((500UL, true), (minutes[2].DownloadedBytes, minutes[2].Partial));
        // The running minute's rate is over the five seconds it has run.
        Assert.Equal(100, Traffic.Rate(minutes[2], 125_000).Down);
    }

    [Fact]
    public void MinuteSlotsCountBackFromTheNewest()
    {
        // The kernel's stamps drift: two in one second, none in the next.
        RatePoint[] points = [new(10_010, 1, 0), new(10_990, 2, 0), new(12_005, 3, 0)];
        var slots = Traffic.Slots(points, TrafficRange.Minute, 12_500);
        Assert.Equal([1, 2, 3], slots[^3..].Select(p => p!.Value.Down));
        // Without new ones they move on.
        Assert.Null(Traffic.Slots(points, TrafficRange.Minute, 17_100)[^1]);
    }

    [Fact]
    public void BarsStandOnPixelsAndNeverVanish()
    {
        var slots = new RatePoint?[] { new(0, 1000, 1), null, new(2, 1, 0) };
        var (bars, zero) = TrafficChart.Layout(slots, 30, 80, gap: 2, scale: 1.5);
        Assert.Equal(60, zero);
        Assert.Equal([0, 2], bars.Select(b => b.Slot));
        Assert.Equal(59, bars[0].Down, 0.4);
        Assert.Equal((TrafficChart.MinBar, 0), (bars[1].Down, bars[1].Up));
        Assert.All(bars, b => Assert.Equal(Math.Round(b.X * 1.5), b.X * 1.5, 6));
    }

    [Theory]
    [InlineData(836, 488)]
    [InlineData(836, 630)]
    [InlineData(1700, 1300)]
    [InlineData(696, 440)]
    public void TheHomePageFillsItsHeight(double width, double height)
    {
        var l = new HomeLayout(width, height);
        double used = l.Top + HomeLayout.ReadoutHeight + l.Chart + l.Summary + l.Padding * 2 + l.PanelHeight + l.Gap + l.Footer;
        // Rows and chart stop growing on a very tall window, and a very short one scrolls.
        if (height is > 480 and < 900) Assert.Equal(height, used, 1.0);
        Assert.InRange(l.Row, 38, 58);
        Assert.InRange(l.RowLimit, 4, 8);
    }
}
