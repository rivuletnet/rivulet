namespace Rivulet;

public enum CodeKind { Plain, Key, String, Number, Comment }

/// <summary>A line of JSONC with its number and its pieces.</summary>
public sealed record CodeLine(int Number, IReadOnlyList<(string Text, CodeKind Kind)> Pieces)
{
    public string Text { get; } = string.Concat(Pieces.Select(p => p.Text));
}

public static class CodeText
{
    /// <summary>Where a line, counted from 0, is once a text became another one: what changed above it moves it.</summary>
    public static int Moved(string was, string now, int line)
    {
        string[] before = was.Split('\n'), after = now.Split('\n');
        int most = Math.Min(before.Length, after.Length), head = 0, tail = 0;
        while (head < most && before[head] == after[head]) head++;
        while (tail < most - head && before[^(tail + 1)] == after[^(tail + 1)]) tail++;
        return line < head ? line : line >= before.Length - tail ? line + after.Length - before.Length : Math.Min(line, after.Length - 1);
    }

    /// <summary>Splits JSONC into lines and colors. Text that is not quite JSON is colored as far as it goes.</summary>
    public static IReadOnlyList<CodeLine> Lines(string text)
    {
        var lines = new List<CodeLine>();
        var pieces = new List<(string, CodeKind)>();
        void Add(ReadOnlySpan<char> part, CodeKind kind)
        {
            for (int end; (end = part.IndexOf('\n')) >= 0; part = part[(end + 1)..])
            {
                if (end > 0) pieces.Add((part[..end].ToString(), kind));
                lines.Add(new(lines.Count + 1, pieces));
                pieces = [];
            }
            if (part.Length > 0) pieces.Add((part.ToString(), kind));
        }
        text = text.ReplaceLineEndings("\n").TrimEnd('\n');
        int at = 0, plain = 0;
        while (at < text.Length)
        {
            var rest = text.AsSpan(at);
            var (length, kind) = rest[0] switch
            {
                '"' => Quoted(text, at),
                '/' when rest.StartsWith("//") => (rest.IndexOf('\n') is >= 0 and var end ? end : rest.Length, CodeKind.Comment),
                '/' when rest.StartsWith("/*") => (rest[2..].IndexOf("*/") is >= 0 and var end ? end + 4 : rest.Length, CodeKind.Comment),
                '-' or (>= '0' and <= '9') or (>= 'a' and <= 'z') => (Word(rest), CodeKind.Number),
                _ => (0, CodeKind.Plain),
            };
            if (length == 0)
            {
                at++;
                continue;
            }
            Add(text.AsSpan(plain, at - plain), CodeKind.Plain);
            Add(text.AsSpan(at, length), kind);
            plain = at += length;
        }
        Add(text.AsSpan(plain), CodeKind.Plain);
        lines.Add(new(lines.Count + 1, pieces));
        return lines;
    }

    private static int Word(ReadOnlySpan<char> rest)
    {
        int n = 1;
        while (n < rest.Length && (char.IsAsciiLetterOrDigit(rest[n]) || rest[n] is '.' or '+' or '-')) n++;
        return n;
    }

    /// <summary>A string, and whether a colon after it makes it a name.</summary>
    private static (int, CodeKind) Quoted(string text, int at)
    {
        int end = at + 1;
        while (end < text.Length && text[end] is not ('"' or '\n')) end += text[end] == '\\' ? 2 : 1;
        end = Math.Min(text.Length, end < text.Length && text[end] == '"' ? end + 1 : end);
        int next = end;
        while (next < text.Length && char.IsWhiteSpace(text[next])) next++;
        return (end - at, next < text.Length && text[next] == ':' ? CodeKind.Key : CodeKind.String);
    }
}
