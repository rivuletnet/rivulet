using System.Text;

namespace Rivulet;

/// <summary>
/// A text as a QR code (ISO/IEC 18004): bytes, with the error correction level M, in the
/// smallest version that holds them.
/// </summary>
public sealed class QrCode
{
    /// <summary>Error correction codewords in a block, and blocks, by version at level M.</summary>
    private static readonly int[]
        Correction = [0, 10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24, 28, 28, 26, 26, 26, 26, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28],
        Blocks = [0, 1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10, 10, 11, 13, 14, 16, 17, 17, 18, 20, 21, 23, 25, 26, 28, 29, 31, 33, 35, 37, 38, 40, 43, 45, 47, 49];

    private readonly bool[,] _dark, _fixed;
    private readonly int _version;

    /// <summary>Modules along a side, without the margin.</summary>
    public int Size { get; }
    public bool this[int x, int y] => _dark[y, x];

    private QrCode(int version)
    {
        (_version, Size) = (version, version * 4 + 17);
        (_dark, _fixed) = (new bool[Size, Size], new bool[Size, Size]);
    }

    /// <summary>Null when it is more than a code holds.</summary>
    public static QrCode? Of(string text)
    {
        byte[] data = Encoding.UTF8.GetBytes(text);
        int version = Enumerable.Range(1, 40).FirstOrDefault(v => 4 + Counter(v) + data.Length * 8 <= Capacity(v) * 8);
        if (version == 0) return null;
        var code = new QrCode(version);
        code.Frame();
        code.Fill(Woven(version, Coded(version, data)));
        // The mask that leaves the least for a camera to mistake.
        int best = Enumerable.Range(0, 8).MinBy(mask =>
        {
            code.Mask(mask);
            code.Format(mask);
            int penalty = code.Penalty();
            code.Mask(mask);
            return penalty;
        });
        code.Mask(best);
        code.Format(best);
        return code;
    }

    private static int Counter(int version) => version < 10 ? 8 : 16;

    /// <summary>Codewords a version has, those for error correction among them.</summary>
    private static int Codewords(int version)
    {
        int bits = (16 * version + 128) * version + 64;
        if (version >= 2)
        {
            int marks = version / 7 + 2;
            bits -= (25 * marks - 10) * marks - 55;
            if (version >= 7) bits -= 36;
        }
        return bits / 8;
    }

    private static int Capacity(int version) => Codewords(version) - Correction[version] * Blocks[version];

    private static byte[] Coded(int version, byte[] data)
    {
        var bits = new List<bool>();
        void Put(int value, int count)
        {
            for (int i = count - 1; i >= 0; i--) bits.Add((value >> i & 1) != 0);
        }
        Put(4, 4);
        Put(data.Length, Counter(version));
        foreach (byte b in data) Put(b, 8);
        int room = Capacity(version) * 8;
        Put(0, Math.Min(4, room - bits.Count));
        Put(0, -bits.Count & 7);
        for (int pad = 0xEC; bits.Count < room; pad ^= 0xEC ^ 0x11) Put(pad, 8);
        return [.. bits.Chunk(8).Select(b => (byte)b.Aggregate(0, (v, bit) => v << 1 | (bit ? 1 : 0)))];
    }

    /// <summary>The blocks with their error correction, a codeword of each after the other.</summary>
    private static byte[] Woven(int version, byte[] data)
    {
        int blocks = Blocks[version], correction = Correction[version], all = Codewords(version), size = data.Length / blocks, longer = data.Length % blocks;
        byte[] divisor = Divisor(correction);
        var parts = new List<byte[]>();
        for (int i = 0, at = 0; i < blocks; i++)
        {
            int length = size + (i < blocks - longer ? 0 : 1);
            parts.Add(data[at..(at += length)]);
        }
        var o = new List<byte>(all);
        for (int i = 0; i <= size; i++) o.AddRange(parts.Where(p => i < p.Length).Select(p => p[i]));
        var checks = parts.ConvertAll(p => Remainder(p, divisor));
        for (int i = 0; i < correction; i++) o.AddRange(checks.Select(c => c[i]));
        return [.. o];
    }

    /// <summary>Reed–Solomon over GF(256) with x⁸+x⁴+x³+x²+1.</summary>
    private static byte Times(byte a, byte b)
    {
        int o = 0;
        for (int i = 7; i >= 0; i--) o = (o << 1 ^ (o >> 7) * 0x11D) ^ (b >> i & 1) * a;
        return (byte)o;
    }

    private static byte[] Divisor(int degree)
    {
        byte[] o = new byte[degree];
        o[^1] = 1;
        byte root = 1;
        for (int i = 0; i < degree; i++)
        {
            for (int j = 0; j < degree; j++) o[j] = (byte)(Times(o[j], root) ^ (j + 1 < degree ? o[j + 1] : 0));
            root = Times(root, 2);
        }
        return o;
    }

    private static byte[] Remainder(byte[] data, byte[] divisor)
    {
        byte[] o = new byte[divisor.Length];
        foreach (byte b in data)
        {
            byte factor = (byte)(b ^ o[0]);
            for (int i = 0; i < o.Length; i++) o[i] = (byte)((i + 1 < o.Length ? o[i + 1] : 0) ^ Times(divisor[i], factor));
        }
        return o;
    }

    private void Set(int x, int y, bool dark) => (_dark[y, x], _fixed[y, x]) = (dark, true);

    /// <summary>What every code of the version has: finders, timing, alignment, and the places of the format and the version.</summary>
    private void Frame()
    {
        for (int i = 0; i < Size; i++)
        {
            Set(6, i, i % 2 == 0);
            Set(i, 6, i % 2 == 0);
        }
        foreach (var (cx, cy) in new[] { (3, 3), (Size - 4, 3), (3, Size - 4) })
            for (int dy = -4; dy <= 4; dy++)
                for (int dx = -4; dx <= 4; dx++)
                    if (cx + dx is var x && cy + dy is var y && x >= 0 && x < Size && y >= 0 && y < Size) Set(x, y, Math.Max(Math.Abs(dx), Math.Abs(dy)) is not (2 or 4));
        int[] marks = Marks();
        for (int i = 0; i < marks.Length; i++)
            for (int j = 0; j < marks.Length; j++)
            {
                if ((i, j) == (0, 0) || (i, j) == (0, marks.Length - 1) || (i, j) == (marks.Length - 1, 0)) continue;
                for (int dy = -2; dy <= 2; dy++)
                    for (int dx = -2; dx <= 2; dx++) Set(marks[i] + dx, marks[j] + dy, Math.Max(Math.Abs(dx), Math.Abs(dy)) != 1);
            }
        Format(0);
        if (_version < 7) return;
        int rest = _version;
        for (int i = 0; i < 12; i++) rest = rest << 1 ^ (rest >> 11) * 0x1F25;
        int bits = _version << 12 | rest;
        for (int i = 0; i < 18; i++)
        {
            bool dark = (bits >> i & 1) != 0;
            Set(Size - 11 + i % 3, i / 3, dark);
            Set(i / 3, Size - 11 + i % 3, dark);
        }
    }

    /// <summary>Where the centers of the alignment patterns are, along both sides.</summary>
    private int[] Marks()
    {
        if (_version == 1) return [];
        int count = _version / 7 + 2, step = (_version * 8 + count * 3 + 5) / (count * 4 - 4) * 2;
        int[] o = new int[count];
        o[0] = 6;
        for (int i = count - 1, at = Size - 7; i > 0; i--, at -= step) o[i] = at;
        return o;
    }

    /// <summary>The level, which is 0 for M, and the mask, twice.</summary>
    private void Format(int mask)
    {
        int rest = mask;
        for (int i = 0; i < 10; i++) rest = rest << 1 ^ (rest >> 9) * 0x537;
        int bits = (mask << 10 | rest) ^ 0x5412;
        bool Bit(int i) => (bits >> i & 1) != 0;
        for (int i = 0; i <= 5; i++) Set(8, i, Bit(i));
        Set(8, 7, Bit(6));
        Set(8, 8, Bit(7));
        Set(7, 8, Bit(8));
        for (int i = 9; i < 15; i++) Set(14 - i, 8, Bit(i));
        for (int i = 0; i < 8; i++) Set(Size - 1 - i, 8, Bit(i));
        for (int i = 8; i < 15; i++) Set(8, Size - 15 + i, Bit(i));
        Set(8, Size - 8, true);
    }

    /// <summary>The data, up and down in columns of two from the right.</summary>
    private void Fill(byte[] data)
    {
        int at = 0;
        for (int right = Size - 1; right >= 1; right -= 2)
        {
            if (right == 6) right = 5;
            for (int step = 0; step < Size; step++)
                for (int j = 0; j < 2; j++)
                {
                    int x = right - j, y = (right + 1 & 2) == 0 ? Size - 1 - step : step;
                    if (_fixed[y, x] || at >= data.Length * 8) continue;
                    _dark[y, x] = (data[at >> 3] >> 7 - (at & 7) & 1) != 0;
                    at++;
                }
        }
    }

    /// <summary>Turns over what a mask covers; the same again takes it back.</summary>
    private void Mask(int mask)
    {
        for (int y = 0; y < Size; y++)
            for (int x = 0; x < Size; x++)
                _dark[y, x] ^= !_fixed[y, x] && mask switch
                {
                    0 => (x + y) % 2 == 0, 1 => y % 2 == 0, 2 => x % 3 == 0, 3 => (x + y) % 3 == 0, 4 => (x / 3 + y / 2) % 2 == 0,
                    5 => x * y % 2 + x * y % 3 == 0, 6 => (x * y % 2 + x * y % 3) % 2 == 0, _ => ((x + y) % 2 + x * y % 3) % 2 == 0,
                };
    }

    private int Penalty()
    {
        int o = 0, dark = 0;
        foreach (bool across in new[] { true, false })
            for (int a = 0; a < Size; a++)
            {
                bool At(int b) => b >= 0 && b < Size && (across ? _dark[a, b] : _dark[b, a]);
                for (int b = 0, run = 0; b < Size; b++)
                {
                    run = b > 0 && At(b) == At(b - 1) ? run + 1 : 1;
                    if (run >= 5) o += run == 5 ? 3 : 1;
                }
                // What looks like a finder, with light before or after it.
                for (int b = -4; b <= Size - 7; b++)
                {
                    bool Finder(int from) => At(from) && !At(from + 1) && At(from + 2) && At(from + 3) && At(from + 4) && !At(from + 5) && At(from + 6);
                    if (b < 0 || !Finder(b)) continue;
                    if (Enumerable.Range(b - 4, 4).All(i => !At(i)) || Enumerable.Range(b + 7, 4).All(i => !At(i))) o += 40;
                }
            }
        for (int y = 0; y < Size; y++)
            for (int x = 0; x < Size; x++)
            {
                if (_dark[y, x]) dark++;
                if (x + 1 < Size && y + 1 < Size && _dark[y, x] == _dark[y, x + 1] && _dark[y, x] == _dark[y + 1, x] && _dark[y, x] == _dark[y + 1, x + 1]) o += 3;
            }
        return o + Math.Abs(dark * 20 - Size * Size * 10) / (Size * Size) * 10;
    }
}
