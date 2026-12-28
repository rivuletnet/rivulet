import Foundation

/// The gradient setting: the color chosen for it and how strongly it shows. The rules are the
/// color table's (`apps/colors.toml`), the results every client shares `apps/fixtures/wash/`.
public struct Wash: Equatable, Sendable {
    /// An sRGB color, `0xrrggbb`.
    public var color: UInt32
    /// 0 for no gradient, else from the weakest to 1.
    public var strength: Double { didSet { strength = Self.shown(strength) } }

    public init(color: UInt32, strength: Double) {
        self.color = color
        self.strength = Self.shown(strength)
    }

    private static func shown(_ strength: Double) -> Double { strength > 0 ? min(max(strength, weakest), 1) : 0 }

    /// What the color table is written in.
    public static let standard = Wash(color: WashPreset.allCases[0].rgb, strength: 0.5)

    /// The weakest gradient. Below it is only off.
    public static let weakest = 0.2

    /// The strength the slider's thumb stops at when it is dragged to one: near the weakest,
    /// what the app comes with and the strongest it catches, and between off and the weakest
    /// it goes to the nearer.
    public static func strength(draggedTo strength: Double) -> Double {
        if strength < weakest / 2 { return 0 }
        return [weakest, standard.strength, 1].first { abs($0 - strength) <= 0.025 } ?? shown(strength)
    }

    /// The strength a step from one towards another goes to, by an arrow key or a screen reader. A
    /// step may be shorter than what a drag has to cross, so it never stays, and it passes no stop.
    static func strength(steppedTo strength: Double, from old: Double) -> Double {
        let passed = min(old, strength) - 0.001...max(old, strength) + 0.001
        let stops = [weakest, standard.strength].filter { passed.contains($0) && abs($0 - old) > 0.001 }
        if let next = stops.min(by: { abs($0 - old) < abs($1 - old) }) { return next }
        return strength < old && strength < weakest ? 0 : shown(strength)
    }

    /// How far down the gradient's colors reach, as a multiple of their positions.
    public var reach: Double { max(1, eased) }

    /// The table's color for this setting.
    public func value(_ color: WashColor, dark: Bool) -> WashValue {
        let source = color.source
        let value = dark ? source.dark : source.light
        let own = OKLab(value.rgb)
        let aside = remainder(own.hue - Self.home, 2 * .pi)
        var lab = own.turned(by: turn + aside * (cos(turn) - 1)).scaled(chroma: vivid)
        guard value.alpha == 1 else { return WashValue(lab.fitted, value.alpha * eased) }
        let over = OKLab((dark ? source.over.source.dark : source.over.source.light).rgb).l
        let rise = own.l - over
        // Past the table's own strength it is the color that grows, so that text keeps its
        // contrast. Only what darkens a light page goes on: near white sRGB has no more color.
        lab.l = over + rise * (!dark && rise < 0 ? gain : min(gain, 1))
        return WashValue(lab.scaled(chroma: gain).fitted)
    }

    private var gain: Double { strength / 0.5 }
    /// Half as fast past the table's own strength.
    private var eased: Double { gain > 1 ? (1 + gain) / 2 : gain }
    private static let home = OKLab(standard.color).hue
    private var turn: Double { OKLab(color).hue - Self.home }
    private var vivid: Double {
        let channels = OKLab.channels(color)
        return min(1, (channels.max()! - channels.min()!) / 0.25)
    }
}

/// A color as the table writes it.
public struct WashValue: Equatable, Sendable {
    public let rgb: UInt32
    public let alpha: Double

    init(_ rgb: UInt32, _ alpha: Double = 1) {
        self.rgb = rgb
        self.alpha = alpha
    }
}

struct WashSource {
    let light: WashValue
    let dark: WashValue
    let over: WashColor
}

/// Björn Ottosson's OKLab, https://bottosson.github.io/posts/oklab/ (public domain).
struct OKLab {
    var l, a, b: Double

    static func channels(_ rgb: UInt32) -> [Double] {
        [16, 8, 0].map { Double((rgb >> $0) & 0xff) / 255 }
    }

    init(_ rgb: UInt32) {
        let c = Self.channels(rgb).map { $0 <= 0.04045 ? $0 / 12.92 : pow(($0 + 0.055) / 1.055, 2.4) }
        let long = cbrt(0.4122214708 * c[0] + 0.5363325363 * c[1] + 0.0514459929 * c[2])
        let medium = cbrt(0.2119034982 * c[0] + 0.6806995451 * c[1] + 0.1073969566 * c[2])
        let short = cbrt(0.0883024619 * c[0] + 0.2817188376 * c[1] + 0.6299787005 * c[2])
        l = 0.2104542553 * long + 0.7936177850 * medium - 0.0040720468 * short
        a = 1.9779984951 * long - 2.4285922050 * medium + 0.4505937099 * short
        b = 0.0259040371 * long + 0.7827717662 * medium - 0.8086757660 * short
    }

    var hue: Double { atan2(b, a) }

    func turned(by angle: Double) -> OKLab {
        var turned = self
        turned.a = a * cos(angle) - b * sin(angle)
        turned.b = a * sin(angle) + b * cos(angle)
        return turned
    }

    func scaled(chroma: Double) -> OKLab {
        var scaled = self
        scaled.a *= chroma
        scaled.b *= chroma
        return scaled
    }

    private var linear: [Double] {
        let long = pow(l + 0.3963377774 * a + 0.2158037573 * b, 3)
        let medium = pow(l - 0.1055613458 * a - 0.0638541728 * b, 3)
        let short = pow(l - 0.0894841775 * a - 1.2914855480 * b, 3)
        return [
            4.0767416621 * long - 3.3077115913 * medium + 0.2309699292 * short,
            -1.2684380046 * long + 2.6097574011 * medium - 0.3413193965 * short,
            -0.0041960863 * long - 0.7034186147 * medium + 1.7076147010 * short,
        ]
    }

    private var inSRGB: Bool { linear.allSatisfy { $0 > -0.0001 && $0 < 1.0001 } }

    /// The nearest sRGB color of this lightness and hue.
    var fitted: UInt32 {
        var fitted = self
        if !inSRGB {
            var (low, high) = (0.0, 1.0)
            for _ in 0..<24 {
                let middle = (low + high) / 2
                if scaled(chroma: middle).inSRGB { low = middle } else { high = middle }
            }
            fitted = scaled(chroma: low)
        }
        return fitted.linear.reduce(0) { rgb, x in
            let x = min(max(x, 0), 1)
            let channel = x <= 0.0031308 ? 12.92 * x : 1.055 * pow(x, 1 / 2.4) - 0.055
            return rgb << 8 | UInt32((channel * 255).rounded())
        }
    }
}
