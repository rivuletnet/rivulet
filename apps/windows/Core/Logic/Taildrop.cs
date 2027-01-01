using System.Globalization;
using System.Text.RegularExpressions;
using Rivulet.Control;

namespace Rivulet;

/// <summary>Names arriving over the network are never paths, including on Windows.</summary>
public static partial class Taildrop
{
    [GeneratedRegex(@"^(?:con|prn|aux|nul|conin\$|conout\$|(?:com|lpt)[0-9¹²³]) *($|\.)", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)]
    private static partial Regex Device { get; }

    [GeneratedRegex(@"(?:\.[a-zA-Z0-9]{0,3}[a-zA-Z][a-zA-Z0-9]{0,3})+$", RegexOptions.NonBacktracking)]
    private static partial Regex Suffix { get; }

    public static string Leaf(string name)
    {
        // Do not put sender-supplied paths or directional overrides in notifications either.
        name = name[(name.LastIndexOfAny(['/', '\\']) + 1)..];
        string leaf = new string([.. name.Select(c => char.IsControl(c) || char.GetUnicodeCategory(c) == UnicodeCategory.Format ||
            c is '<' or '>' or ':' or '"' or '|' or '?' or '*' ? '_' : c)]).TrimEnd(' ', '.');
        if (leaf.Length == 0) leaf = "_";
        if (Device.IsMatch(leaf) || leaf.Equals("desktop.ini", StringComparison.OrdinalIgnoreCase)) leaf = "_" + leaf;
        // Shell shortcuts can contact a remote host merely by displaying their icon.
        if (Path.GetExtension(leaf).ToLowerInvariant() is ".lnk" or ".url" or ".scf" or ".library-ms" or ".search-ms" or ".website")
            leaf += ".download";
        return Fit(leaf, "");
    }

    // Leave room for the counter, preserving compound extensions like .tar.gz.
    private static string Fit(string name, string counter)
    {
        string ext = Suffix.Match(name, 1).Value;
        if (ext.Length > 64) ext = Path.GetExtension(name);
        if (ext.Length > 64) ext = "";
        int length = Math.Min(name.Length - ext.Length, 240 - counter.Length - ext.Length);
        if (length > 0 && char.IsHighSurrogate(name[length - 1])) length--;
        return name[..length] + counter + ext;
    }

    internal static string Next(string name)
    {
        string ext = Suffix.Match(name, 1).Value;
        string stem = name[..^ext.Length];
        int open = stem.LastIndexOf(" (", StringComparison.Ordinal);
        ulong n = 0;
        if (open > 0 && stem.EndsWith(')') && ulong.TryParse(stem.AsSpan(open + 2, stem.Length - open - 3),
                NumberStyles.None, CultureInfo.InvariantCulture, out ulong found) && found is > 0 and < ulong.MaxValue)
        {
            n = found;
            name = stem[..open] + ext;
        }
        return Fit(name, FormattableString.Invariant($" ({n + 1})"));
    }

    internal static string Place(string temporary, string name)
    {
        string folder = Path.GetDirectoryName(temporary)!;
        string leaf = Leaf(name);
        for (int i = 0; i < 1000; i++, leaf = Next(leaf))
        {
            string path = Path.Combine(folder, leaf);
            try
            {
                File.Move(temporary, path, overwrite: false);
                return path;
            }
            catch (IOException) when (Path.Exists(path)) { }
        }
        throw new IOException();
    }

    public static int Percent(TaildropSending file) => file.Size == 0 ? 100 : (int)Math.Min(100, 100d * file.Sent / file.Size);

    public static string Progress(TaildropSending file) => file.State switch
    {
        TaildropSendState.Sending => L.F("TaildropSending", Percent(file)),
        TaildropSendState.Done => L.Get("TaildropSent"),
        TaildropSendState.Canceled => Words.Text(TextTable.Reason, "outbound.cancelled"),
        _ => Words.Text(TextTable.Reason, "taildrop.failed"),
    };
}
