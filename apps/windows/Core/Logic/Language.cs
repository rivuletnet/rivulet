using System.Globalization;
using System.Resources;

namespace Rivulet;

/// <summary>Display language, selected before constructing any views. Protocol values keep their own formats.</summary>
public static class L
{
    internal static readonly ResourceManager Resources = new("Rivulet.Strings", typeof(L).Assembly);

    public static string Resolve(string? choice, IEnumerable<string> preferred)
    {
        if (choice is "en" or "ru" or "zh") return choice;
        foreach (string tag in preferred)
        {
            string language = tag.Split('-', 2)[0].ToLowerInvariant();
            if (language is "en" or "ru" or "zh") return language;
        }
        return "en";
    }

    public static CultureInfo Culture(string code) => CultureInfo.GetCultureInfo(code switch
    {
        "ru" => "ru-RU", "zh" => "zh-CN", _ => "en-US",
    });

    public static void Start(string code)
    {
        CultureInfo.CurrentUICulture = CultureInfo.DefaultThreadCurrentUICulture = Culture(code);
        Control.TextTable.Language = Language;
    }

    public static CultureInfo Current => CultureInfo.CurrentUICulture;
    public static string Language => Current.TwoLetterISOLanguageName;
    public static string Manual => "https://rivuletnet.github.io/rivulet/" + (Language == "zh" ? "" : Language + "/");

    public static string Get(string key) => Resources.GetString(key, Current) ?? throw new MissingManifestResourceException(key);

    public static string F(string key, params object?[] args) => string.Format(Current, Get(key), args);

    public static string Count(string key, decimal number, bool grouped = false)
    {
        string form = Language != "ru" ? number == 1 ? "One" : "Other"
            : number % 100 is >= 11 and <= 14 ? "Other"
            : (number % 10) switch { 1 => "One", >= 2 and <= 4 => "Few", _ => "Other" };
        return F(key + form, grouped ? number.ToString("#,0", Current) : number);
    }
}
