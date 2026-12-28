using System.Buffers.Binary;
using System.Text;

namespace Rivulet;

/// <summary>Where a shortcut leads, read from its file as [MS-SHLLINK] lays it out.</summary>
public static class ShellLink
{
    private const int Header = 0x4C, HasIdList = 1, HasLinkInfo = 2, HasArguments = 0x20;

    /// <summary>The path on this computer; null for a shortcut to anything else. Told is one that says to the program what to do: its name is of that, and may not be the program's.</summary>
    public static (string Path, bool Told)? Target(ReadOnlySpan<byte> file)
    {
        static int Int(ReadOnlySpan<byte> at, int offset) => BinaryPrimitives.ReadInt32LittleEndian(at[offset..]);
        try
        {
            if (Int(file, 0) != Header) return null;
            int flags = Int(file, 20);
            if ((flags & HasLinkInfo) == 0) return null;
            int at = Header + ((flags & HasIdList) == 0 ? 0 : 2 + BinaryPrimitives.ReadUInt16LittleEndian(file[Header..]));
            var info = file.Slice(at, Int(file, at));
            // The path in Unicode is only there where the header has room for it.
            bool wide = Int(info, 4) >= 0x24;
            if ((Int(info, 8) & 1) == 0) return null;
            return (wide ? Wide(info[Int(info, 28)..]) + Wide(info[Int(info, 32)..]) : Narrow(info[Int(info, 16)..]) + Narrow(info[Int(info, 24)..])) is { Length: > 0 } path ? (path, (flags & HasArguments) != 0) : null;
        }
        catch (ArgumentOutOfRangeException)
        {
            return null;
        }
    }

    private static string Wide(ReadOnlySpan<byte> at)
    {
        int end = 0;
        while (end + 1 < at.Length && (at[end] | at[end + 1]) != 0) end += 2;
        return Encoding.Unicode.GetString(at[..end]);
    }

    /// <summary>In the computer's own code page: a path beyond ASCII cannot be told from it, and has the other form as well.</summary>
    private static string Narrow(ReadOnlySpan<byte> at) => Encoding.Latin1.GetString(at[..Math.Max(0, at.IndexOf((byte)0))]);
}
