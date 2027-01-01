using System.Globalization;

namespace Rivulet;

/// <summary>A text around a name, as `第 4 条「cn sites」前面`.</summary>
public static class Quoted
{
    /// <summary>How much of the name's end stays with what follows it.</summary>
    private const int Kept = 5;

    /// <summary>The part that can be cut at its end, and the part that is always there. Without anything after the name, all of it can be cut.</summary>
    public static (string Start, string End) Halves(string text)
    {
        var (left, right) = L.Language switch { "ru" => ('«', '»'), "en" => ('“', '”'), _ => ('「', '」') };
        int open = text.IndexOf(left), close = text.LastIndexOf(right);
        if (open < 0 || close < open || close == text.Length - 1) return (text, "");
        string name = text[(open + 1)..close];
        // Not inside a letter that is made of several characters.
        int[] letters = StringInfo.ParseCombiningCharacters(name);
        int at = open + 1 + (letters.Length > 2 * Kept ? letters[^Kept] : letters.Length > 0 ? letters[letters.Length / 2] : 0);
        return (text[..at], text[at..]);
    }
}
