using System.Globalization;

namespace Rivulet.App;

/// <summary>
/// The command line. `--sample [scene]` plays the recorded kernel instead of connecting to
/// one; with it, `--page`, `--theme` and `--size` set up a screenshot, and `--notice`
/// shows the notifications of the recording. `--pipe <name>` connects to a kernel of its own
/// directories. A shared configuration by its path is imported.
/// </summary>
public sealed record Options
{
    public string? Language { get; private init; }
    public bool Sample { get; private init; }
    public string? Scene { get; private init; }
    public PageKind? Page { get; private init; }
    public string? Target { get; private init; }
    public Preferences.Looks? Look { get; private init; }
    public (int Width, int Height)? Size { get; private init; }
    /// <summary>The control pipe, without `\\.\pipe\`; the usual ones when not given.</summary>
    public string? Pipe { get; private init; }
    public bool Notice { get; private init; }
    /// <summary>Started with Windows: only the icon in the notification area shows.</summary>
    public bool Hidden { get; private init; }

    /// <summary>A shared configuration that was opened with the app.</summary>
    public string? File { get; private init; }

    public const string HiddenSwitch = "--hidden";

    public static Options Parse(string[] args)
    {
        var o = new Options();
        for (int i = 0; i < args.Length; i++)
        {
            string? Next() => i + 1 < args.Length && !args[i + 1].StartsWith("--", StringComparison.Ordinal) ? args[++i] : null;
            o = args[i] switch
            {
                "--language" => o with { Language = Next() },
                "--sample" => o with { Sample = true, Scene = Next() },
                "--page" => Enum.TryParse(Next(), true, out PageKind page) ? o with { Page = page } : o,
                "--target" => o with { Target = Next() },
                "--theme" => Enum.TryParse(Next(), true, out Preferences.Looks look) ? o with { Look = look } : o,
                "--size" => Next()?.Split('x') is [var w, var h] && int.TryParse(w, CultureInfo.InvariantCulture, out int x) && int.TryParse(h, CultureInfo.InvariantCulture, out int y)
                    ? o with { Size = (x, y) } : o,
                "--pipe" => o with { Pipe = Next() },
                "--notice" => o with { Notice = true },
                HiddenSwitch => o with { Hidden = true },
                var path when path.EndsWith(ShareText.Extension, StringComparison.OrdinalIgnoreCase) => o with { File = path },
                _ => o,
            };
        }
        return o;
    }
}
