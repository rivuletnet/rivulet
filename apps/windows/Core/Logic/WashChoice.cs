namespace Rivulet;

/// <summary>
/// The gradient setting: the color chosen for it and how strongly it shows. The rules are the
/// color table's (<c>apps/colors.toml</c>), the results every client shares <c>apps/fixtures/wash/</c>.
/// </summary>
/// <param name="Color">An sRGB color, <c>0xrrggbb</c>.</param>
/// <param name="Strength">From 0, no gradient, to 1.</param>
public readonly record struct WashChoice(uint Color, double Strength)
{
    /// <summary>The strength the color table is written in.</summary>
    public const double Usual = 0.5;

    /// <summary>How far down the gradient's colors reach, as a multiple of their positions.</summary>
    public double Reach => Math.Max(1, Eased);

    private double Gain => Strength / Usual;
    /// <summary>Half as fast past the table's own strength.</summary>
    private double Eased => Gain > 1 ? (1 + Gain) / 2 : Gain;

    /// <summary>What a translucent color of the table becomes.</summary>
    /// <param name="home">The first color offered, which the table is written in.</param>
    public (uint Color, double Opacity) Turn(uint color, double opacity, uint home)
    {
        var own = new Oklab(color);
        double from = new Oklab(home).Hue, turn = new Oklab(Color).Hue - from, aside = Math.IEEERemainder(own.Hue - from, 2 * Math.PI);
        double[] channels = Oklab.Channels(Color);
        double vivid = Math.Min(1, (channels.Max() - channels.Min()) / 0.25);
        return (own.Turned(turn + aside * (Math.Cos(turn) - 1)).Faded(vivid).Nearest, opacity * Eased);
    }

    /// <summary>A strength as it can be chosen: none, or from the weakest on.</summary>
    public static double Allowed(double strength) => strength <= 0 ? 0 : Math.Clamp(strength, WashScale.Weakest, 1);

    public string Hex => $"#{Color:x6}";

    /// <summary>A color as <see cref="Hex"/> writes it.</summary>
    public static uint? Parse(string? text) =>
        text is ['#', .. { Length: 6 } digits] && uint.TryParse(digits, System.Globalization.NumberStyles.AllowHexSpecifier, System.Globalization.CultureInfo.InvariantCulture, out uint color) ? color : null;

    /// <summary>Björn Ottosson's OKLab, https://bottosson.github.io/posts/oklab/ (public domain).</summary>
    private readonly record struct Oklab(double L, double A, double B)
    {
        public Oklab(uint color) : this(0, 0, 0)
        {
            double[] c = [.. Channels(color).Select(x => x <= 0.04045 ? x / 12.92 : Math.Pow((x + 0.055) / 1.055, 2.4))];
            double l = Math.Cbrt(0.4122214708 * c[0] + 0.5363325363 * c[1] + 0.0514459929 * c[2]);
            double m = Math.Cbrt(0.2119034982 * c[0] + 0.6806995451 * c[1] + 0.1073969566 * c[2]);
            double s = Math.Cbrt(0.0883024619 * c[0] + 0.2817188376 * c[1] + 0.6299787005 * c[2]);
            L = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
            A = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
            B = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;
        }

        public static double[] Channels(uint color) => [(color >> 16) / 255.0, ((color >> 8) & 0xff) / 255.0, (color & 0xff) / 255.0];

        public double Hue => Math.Atan2(B, A);

        public Oklab Turned(double angle) => new(L, A * Math.Cos(angle) - B * Math.Sin(angle), A * Math.Sin(angle) + B * Math.Cos(angle));

        public Oklab Faded(double chroma) => new(L, A * chroma, B * chroma);

        private double[] Linear
        {
            get
            {
                double l = Math.Pow(L + 0.3963377774 * A + 0.2158037573 * B, 3), m = Math.Pow(L - 0.1055613458 * A - 0.0638541728 * B, 3), s = Math.Pow(L - 0.0894841775 * A - 1.2914855480 * B, 3);
                return
                [
                    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
                    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
                    -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
                ];
            }
        }

        private bool Fits => Linear.All(x => x is > -0.0001 and < 1.0001);

        /// <summary>The nearest sRGB color of this lightness and hue.</summary>
        public uint Nearest
        {
            get
            {
                var fitted = this;
                if (!Fits)
                {
                    (double low, double high) = (0, 1);
                    for (int i = 0; i < 24; i++)
                    {
                        double middle = (low + high) / 2;
                        if (Faded(middle).Fits) low = middle;
                        else high = middle;
                    }
                    fitted = Faded(low);
                }
                return fitted.Linear.Aggregate(0u, (color, x) =>
                {
                    x = Math.Clamp(x, 0, 1);
                    return color << 8 | (uint)Math.Round((x <= 0.0031308 ? 12.92 * x : 1.055 * Math.Pow(x, 1 / 2.4) - 0.055) * 255, MidpointRounding.AwayFromZero);
                });
            }
        }
    }
}
