import RivuletKit
import SwiftUI

/// A site's icon (``SiteIcons``) on a rounded square: every icon the same size, corner and
/// plate, so a column of them reads evenly; one with a transparent ground sits on the
/// plate a little inset. Domains without artwork use a web symbol.
public struct SiteIconView: View {
    let domain: String?
    let name: String
    var size: CGFloat
    /// Without artwork, the web symbol even without a domain: a connection's placeholder is
    /// the same for every one.
    var globe = false

    public init(domain: String?, name: String, size: CGFloat = 20) {
        self.domain = domain
        self.name = name
        self.size = size
    }

    /// A connection's icon: its site's, else the one placeholder every connection shares.
    public init(flow domain: String?, size: CGFloat = 20) {
        self.domain = domain
        self.name = ""
        self.size = size
        self.globe = true
    }

    public var body: some View {
        let shape = RoundedRectangle(cornerRadius: size * 0.24, style: .continuous)
        let icon = domain.flatMap { SiteIcons.shared.icon(for: $0) }
        ZStack {
            shape.fill(icon == nil ? Theme.fill : Theme.iconPlate)
            if let icon {
                Image(decorative: icon.image, scale: 1)
                    .resizable().interpolation(.high).antialiased(true)
                    .aspectRatio(contentMode: .fit)
                    .padding(icon.opaqueCorners ? 0 : size * 0.14)
            } else if domain != nil || globe {
                GlyphView(.site)
                    .font(.system(size: size * 0.62, weight: .medium))
                    .foregroundStyle(Theme.t3)
                    .accessibilityHidden(true)
            } else {
                let mark = Self.initial(name)
                Text(mark).font(.system(size: size * (mark.count > 1 ? 0.42 : 0.5), weight: .semibold, design: .rounded))
                    .lineLimit(1).minimumScaleFactor(0.8).foregroundStyle(Theme.t2)
            }
        }
        .frame(width: size, height: size)
        .clipShape(shape)
        .overlay(shape.strokeBorder(Theme.line, lineWidth: 0.5))
    }

    /// The first character: a letter in capitals, a Chinese name's first character.
    public static func initial(_ name: String) -> String {
        name.trimmingCharacters(in: .whitespaces).first.map { String($0).uppercased() } ?? "·"
    }
}
