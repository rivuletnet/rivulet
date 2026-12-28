using System.Buffers.Binary;
using System.Text;
using Xunit;

namespace Rivulet.Tests;

/// <summary>Shortcuts put together field by field, as [MS-SHLLINK] lays them out.</summary>
public class ShellLinkTests
{
    private static byte[] Int(params int[] values)
    {
        var all = new byte[values.Length * 4];
        for (int i = 0; i < values.Length; i++) BinaryPrimitives.WriteInt32LittleEndian(all.AsSpan(i * 4), values[i]);
        return all;
    }

    /// <summary>A header of 76 bytes, the list of ids if there is one, and where the file is.</summary>
    private static byte[] Shortcut(int flags, byte[] ids, byte[] info) => [.. Int(0x4C, 0, 0, 0, 0, flags), .. new byte[0x4C - 24], .. ids, .. info];

    private static byte[] Narrow(string path, int kind = 1)
    {
        byte[] text = [.. Encoding.Latin1.GetBytes(path), 0, 0];
        return [.. Int(28 + text.Length, 28, kind, 0, 28, 0, 28 + text.Length - 1), .. text];
    }

    private static byte[] Wide(string folder, string rest)
    {
        byte[] first = [.. Encoding.Unicode.GetBytes(folder), 0, 0], second = [.. Encoding.Unicode.GetBytes(rest), 0, 0];
        int at = 36 + 2;
        return [.. Int(at + first.Length + second.Length, 36, 1, 0, 36, 0, 37, at, at + first.Length), 0, 0, .. first, .. second];
    }

    [Fact]
    public void ReadsThePathInEitherForm()
    {
        Assert.Equal(@"C:\Program Files\Example\example.exe", ShellLink.Target(Shortcut(2, [], Narrow(@"C:\Program Files\Example\example.exe")))?.Path);
        Assert.Equal(@"C:\示例\浏览器.exe", ShellLink.Target(Shortcut(2, [], Wide(@"C:\示例\", "浏览器.exe")))?.Path);
    }

    [Fact]
    public void PassesOverTheListOfIds() =>
        Assert.Equal(@"D:\a.exe", ShellLink.Target(Shortcut(3, [5, 0, 1, 2, 3, 4, 5], Narrow(@"D:\a.exe")))?.Path);

    [Fact]
    public void TellsAShortcutToTheProgramFromOneToWhatItDoes()
    {
        Assert.Equal((@"C:\a.exe", false), ShellLink.Target(Shortcut(2, [], Narrow(@"C:\a.exe"))));
        Assert.Equal((@"C:\a.exe", true), ShellLink.Target(Shortcut(0x22, [], Narrow(@"C:\a.exe"))));
    }

    [Fact]
    public void SaysNothingOfWhatIsNoFileHere()
    {
        Assert.Null(ShellLink.Target(Shortcut(1, [0, 0], [])));
        Assert.Null(ShellLink.Target(Shortcut(2, [], Narrow(@"\\server\a.exe", 2))));
        Assert.Null(ShellLink.Target("not a shortcut"u8));
        byte[] whole = Shortcut(2, [], Wide(@"C:\", "a.exe"));
        // Cut short anywhere it is no shortcut, or one with less of the path, and never a failure.
        for (int i = 0; i < whole.Length; i++) _ = ShellLink.Target(whole.AsSpan(0, i));
    }
}
