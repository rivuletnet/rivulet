using Rivulet.Control;

namespace Rivulet.Tests;

public class FormatTests
{
    /// <summary>However narrow it is, it still says that the place is in front of the rule.</summary>
    [Theory]
    [InlineData("第 4 条「cn sites」前面", "第 4 条「cn s", "ites」前面")]
    [InlineData("第 12 条「域名后缀 a-long-name.example.com」前面", "第 12 条「域名后缀 a-long-name.exampl", "e.com」前面")]
    [InlineData("第 1 条「👨‍👩‍👧👨‍👩‍👧」前面", "第 1 条「👨‍👩‍👧", "👨‍👩‍👧」前面")]
    [InlineData("最后", "最后", "")]
    [InlineData("「tokyo」", "「tokyo」", "")]
    public void WhatFollowsAQuotedNameIsNeverCut(string text, string start, string end) => Assert.Equal((start, end), Quoted.Halves(text));

    [Theory]
    [InlineData(0, "0 B")]
    [InlineData(512, "512 B")]
    [InlineData(999.4, "999 B")]
    [InlineData(999.6, "1.00 KB")]
    [InlineData(4_214_000, "4.21 MB")]
    [InlineData(18_400_000_000, "18.4 GB")]
    [InlineData(999_600, "1.00 MB")]
    [InlineData(double.NaN, "0 B")]
    public void Bytes(double value, string text) => Assert.Equal(text, Format.Bytes(value));

    [Fact]
    public void Rates() => Assert.Equal(("4.21", "MB/s"), Format.SplitRate(4_214_000));

    [Theory]
    [InlineData(0.01, "<0.1 ms")]
    [InlineData(8.4, "8.4 ms")]
    [InlineData(9.96, "10 ms")]
    [InlineData(71.5, "72 ms")]
    [InlineData(-1, "—")]
    public void Milliseconds(double value, string text) => Assert.Equal(text, Format.Ms(value));

    [Fact]
    public void KernelMilliseconds()
    {
        Assert.Equal("<1", Format.MsFigure(null, 0));
        Assert.Equal("8", Format.MsFigure(null, 8));
        Assert.Equal("8.4", Format.MsFigure(8_372, 8));
        Assert.Equal("0", Format.MsFigure(0, 0));
    }

    [Theory]
    [InlineData(10, "刚刚")]
    [InlineData(120, "2 分钟前")]
    [InlineData(7300, "2 小时前")]
    [InlineData(200_000, "2 天前")]
    public void Ago(int seconds, string text) => Assert.Equal(text, Format.Ago(1_000_000_000_000, 1_000_000_000_000 + (ulong)seconds * 1000));

    [Theory]
    [InlineData(59, "不到 1 分钟后")]
    [InlineData(61, "2 分钟后")]
    [InlineData(3540, "59 分钟后")]
    [InlineData(3541, "1 小时后")]
    [InlineData(3600, "1 小时后")]
    [InlineData(7199, "1 小时后")]
    public void Until(int seconds, string text) => Assert.Equal(text, Format.Until(1_000_000_000_000 + (ulong)seconds * 1000, 1_000_000_000_000));

    [Fact]
    public void Elapsed() => Assert.Equal("2 小时 5 分", Format.Elapsed(0, 7_500_000));

    [Fact]
    public void ReasonsComeFromTheTable()
    {
        var args = Wire.Write(new { stage = "connect", timeout_ms = 5000 }).EnumerateObject().ToDictionary(p => p.Name, p => p.Value);
        string? text = ReasonText.Phrase(ReasonCode.LatencyTimeout.Name(), args);
        Assert.Contains("5 s", text);
        Assert.DoesNotContain("{", text);
        Assert.Equal("said in English", ReasonText.Of(null, null, "said in English"));
    }

    [Fact]
    public void EveryPhraseFills()
    {
        // A phrase without its values keeps no placeholder, whatever the kernel leaves out.
        foreach (string phrase in TextTable.Reason.Values.Concat(TextTable.Conclusion.Values).Concat(TextTable.Attention.Values))
            Assert.DoesNotContain("{", TextTable.Fill(phrase, new Dictionary<string, string>()));
    }

    [Fact]
    public void EveryWordAskedForByItsKeyIsInTheTable()
    {
        // A key the table does not have shows on the page as it is.
        string client = Path.GetFullPath(Path.Combine(Path.GetDirectoryName(Here())!, ".."));
        var asked = new[] { "App", "Core" }.SelectMany(part => Directory.EnumerateFiles(Path.Combine(client, part), "*.cs", SearchOption.AllDirectories))
            .SelectMany(file => System.Text.RegularExpressions.Regex.Matches(File.ReadAllText(file), "Words\\.Word\\(\"([^\"]+)\"\\)")).Select(m => m.Groups[1].Value).ToHashSet();
        Assert.NotEmpty(asked);
        Assert.DoesNotContain(asked, key => !TextTable.Word.ContainsKey(key));

        static string Here([System.Runtime.CompilerServices.CallerFilePath] string path = "") => path;
    }
}
