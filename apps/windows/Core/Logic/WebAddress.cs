using System.Text.RegularExpressions;

namespace Rivulet;

/// <summary>An `http(s)://` address as it is typed or pasted, wherever one is asked for.</summary>
public static partial class WebAddress
{
    private const string Tail = @"(?::[0-9]{1,5})?(?:[/?#]\S*)?\z";
    private const RegexOptions Loose = RegexOptions.IgnoreCase | RegexOptions.CultureInvariant;

    [GeneratedRegex(@"\Ahttps?://(?:[^\s/?#@]*@)?(?:\[[0-9a-f:.]+\]|[^\s/?#@:\[\]]+)" + Tail, Loose)]
    private static partial Regex Whole { get; }

    [GeneratedRegex(@"\A(?:[\p{L}\p{N}](?:[\p{L}\p{N}-]*[\p{L}\p{N}])?\.)+(?:\p{L}{2,}|xn--[a-z0-9-]+)" + Tail, Loose)]
    private static partial Regex DomainFirst { get; }

    [GeneratedRegex(@"\A(?:[0-9]{1,3}(?:\.[0-9]{1,3}){3}|\[[0-9a-f:.]+\]|localhost)" + Tail, Loose)]
    private static partial Regex IpFirst { get; }

    /// <summary>What stands before and after `://`, however that was mistyped.</summary>
    [GeneratedRegex(@"\A([a-z][a-z0-9+.\-]*)(?:[:;：；][/／\\]{0,2}|[/／\\]{2})(\S*)\z", Loose)]
    private static partial Regex Beginning { get; }

    private static (string Scheme, string Host)? Start(string t) => Beginning.Match(t) is { Success: true } m ? (m.Groups[1].Value, m.Groups[2].Value) : null;

    private static bool IsWeb(string scheme) => scheme.ToLowerInvariant() is "http" or "https";

    /// <summary>`htp`, `ttps`, `httsp`: whether one letter more, less or other, or two swapped, makes it `http` or `https`.</summary>
    private static bool IsNearlyWeb(string scheme) => Near(scheme.ToLowerInvariant(), "http") || Near(scheme.ToLowerInvariant(), "https");

    private static bool Near(string a, string b)
    {
        int least = Math.Min(a.Length, b.Length), head = 0, tail = 0;
        while (head < least && a[head] == b[head]) head++;
        while (tail < least - head && a[^(tail + 1)] == b[^(tail + 1)]) tail++;
        string x = a[head..^tail], y = b[head..^tail];
        return Math.Max(x.Length, y.Length) <= 1 || x.Length == 2 && y.Length == 2 && x[0] == y[1] && x[1] == y[0];
    }

    private static readonly string NoHost = L.Get("MissingDomainAfterHttps");

    /// <summary>
    /// The address a text is, trimmed; one that starts with a domain name gets its `https://`,
    /// and what was mistyped after `http` is put right. Null for anything else: a node's link, a
    /// configuration, an IP address, which may as well be `http://`.
    /// </summary>
    public static string? Complete(string text)
    {
        string t = text.Trim();
        if (Whole.IsMatch(t)) return t;
        if (Start(t) is var (scheme, rest) && IsWeb(scheme) && Whole.IsMatch($"{scheme}://{rest}")) return $"{scheme}://{rest}";
        return DomainFirst.IsMatch(t) ? "https://" + t : null;
    }

    /// <summary>What keeps a text that has to be an address from being one.</summary>
    public static string? Problem(string text)
    {
        string t = text.Trim();
        if (Complete(t) is not null) return null;
        if (t.Length == 0) return L.Get("EnterAnAddress");
        if (t.Any(char.IsWhiteSpace)) return L.Get("AddressContainsASpaceOrLineBreak");
        if (IpFirst.IsMatch(t)) return L.Get("MissingHttpsOrHttpPrefix");
        // Only begun.
        if (new[] { "https://", "http://" }.Any(s => s.StartsWith(t, StringComparison.OrdinalIgnoreCase))) return NoHost;
        if (Start(t) is not var (scheme, rest) || !IsWeb(scheme) && !IsNearlyWeb(scheme) && !t.Contains("://", StringComparison.Ordinal)) return ReasonText.Phrase("import.invalid_url", null);
        if (!IsWeb(scheme)) return L.Get("AddressMustStartWithHttpsOrHttp");
        return rest.Length == 0 || rest[0] is '/' or '?' ? NoHost : L.Get("InvalidAddress");
    }

    /// <summary><see cref="Problem"/> of what can only be meant as an address, where a node's link or a whole configuration may stand too.</summary>
    public static string? Broken(string text)
    {
        string t = text.Trim();
        bool meant = Start(t) is var (scheme, _) && (IsWeb(scheme) || IsNearlyWeb(scheme)) || IpFirst.IsMatch(t);
        return meant && !t.Any(char.IsWhiteSpace) ? Problem(t) : null;
    }
}
