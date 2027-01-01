using System.Collections;
using System.Globalization;
using System.Runtime.CompilerServices;
using System.Text;

namespace Rivulet.Tests;

public class LanguageTests
{
    // The shared fixtures describe the Chinese UI.
    [ModuleInitializer]
    internal static void Initialize() => L.Start("zh");

    [Theory]
    [InlineData("system", "es-MX,zh-Hant-TW,en", "zh")]
    [InlineData("system", "de,ru-UA,zh-CN", "ru")]
    [InlineData("system", "de", "en")]
    [InlineData("en", "ru,zh", "en")]
    [InlineData("ru", "zh", "ru")]
    public void Preferred(string choice, string list, string expected) =>
        Assert.Equal(expected, L.Resolve(choice, list.Split(',')));

    [Fact]
    public void TranslationsHaveAllArguments()
    {
        static Dictionary<string, int> Keys(CultureInfo culture)
        {
            var entries = L.Resources.GetResourceSet(culture, true, false)!;
            return entries.Cast<DictionaryEntry>().ToDictionary(e => (string)e.Key, e => CompositeFormat.Parse((string)e.Value!).MinimumArgumentCount);
        }
        var baseline = Keys(CultureInfo.InvariantCulture);
        Assert.NotEmpty(baseline);
        foreach (string code in new[] { "zh", "ru" })
            Assert.Equal(baseline.OrderBy(e => e.Key), Keys(CultureInfo.GetCultureInfo(code)).OrderBy(e => e.Key));
    }

    [Fact]
    public void RussianQuantitiesAndDates()
    {
        CultureInfo.CurrentUICulture = L.Culture("ru");
        Assert.Equal("1 узел", L.Count("Node", 1));
        Assert.Equal("22 узла", L.Count("Node", 22));
        Assert.Equal("111 узлов", L.Count("Node", 111));
        Assert.Equal("1,50 MB/с", Format.Rate(1500000));
        Assert.Equal("через 2 мин", Format.Until(120000, 0));
        Assert.Equal("2 мин", Format.Left(120000, 0));
        Assert.Equal("https://rivuletnet.github.io/rivulet/ru/", L.Manual);
    }
}
