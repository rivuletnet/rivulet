using System.Collections;
using System.Globalization;
using System.Runtime.CompilerServices;
using System.Text;
using System.Text.Json;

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

    [Theory]
    [InlineData("zh", "强制使用可靠流", "只用 IP 包", "省略时")]
    [InlineData("en", "Require reliable streams", "IP packets only", "By default")]
    [InlineData("ru", "Требовать надёжные потоки", "Только IP-пакеты", "По умолчанию")]
    public void TsubasaStreamLabelsKeepBooleanValues(string code, string enabled, string disabled, string description)
    {
        CultureInfo.CurrentUICulture = L.Culture(code);
        using var stream = typeof(Catalog).Assembly.GetManifestResourceStream("sample/schema.json")!;
        using var schema = JsonDocument.Parse(stream);
        var catalog = new Catalog(schema.RootElement);
        var streams = catalog.Spec("tsubasa")!.Fields.Single(f => f.Name == "streams");
        Assert.Equal("Streams", streams.Title);
        Assert.StartsWith(description, streams.Description);
        var (kind, choices) = catalog.Input(streams);
        Assert.Equal(Catalog.InputKind.Choice, kind);
        Assert.Equal([enabled, disabled], choices.Select(c => c.Title));
        Assert.Equal("[true,false]", JsonSerializer.Serialize(choices.Select(c => c.Value)));
    }

    [Fact]
    public void OnlyExactSchemaCaptionsAreTranslated()
    {
        CultureInfo.CurrentUICulture = L.Culture("en");
        using var schema = JsonDocument.Parse("""
            {"properties":{"名字":{"title":"名字","description":"名字!","enum":["名字","other"]}}}
            """);
        var field = Assert.Single(Catalog.Empty.Fields(schema.RootElement));
        Assert.Equal("名字", field.Name);
        Assert.Equal("Name", field.Title);
        Assert.Equal("名字!", field.Description);
        var first = Catalog.Empty.Input(field).Choices[0];
        Assert.Equal("名字", first.Title);
        Assert.Equal("名字", first.Value.GetString());
    }

    [Fact]
    public void RussianQuantitiesAndDates()
    {
        CultureInfo.CurrentUICulture = L.Culture("ru");
        Assert.Equal("1 узел", L.Count("Node", 1));
        Assert.Equal("22 узла", L.Count("Node", 22));
        Assert.Equal("111 узлов", L.Count("Node", 111));
        Assert.Equal("1,50 МБ/с", Format.Rate(1500000));
        Assert.Equal("через 2 мин", Format.Until(120000, 0));
        Assert.Equal("2 мин", Format.Left(120000, 0));
        Assert.Equal("https://rivuletnet.github.io/rivulet/ru/", L.Manual);
    }
}
