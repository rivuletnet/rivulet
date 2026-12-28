namespace Rivulet.Tests;

public class SequenceTests
{
    /// <summary>One that goes past others is the one that crosses them, whichever way it goes.</summary>
    [Theory]
    [InlineData("0 1 2 3", "0 1 2 3")]
    [InlineData("1 2 3 0", "1 2 3")]
    [InlineData("3 0 1 2", "0 1 2")]
    [InlineData("0 3 4 1 2 5", "0 3 4 5")]
    [InlineData("2 5 9", "2 5 9")]
    [InlineData("", "")]
    public void WhatDoesNotPassTheOthersStays(string were, string kept)
    {
        int[] places = [.. were.Split(' ', StringSplitOptions.RemoveEmptyEntries).Select(int.Parse)];
        var stay = Sequence.Kept(places);
        Assert.Equal(kept, string.Join(' ', places.Where((_, i) => stay.Contains(i))));
    }
}
