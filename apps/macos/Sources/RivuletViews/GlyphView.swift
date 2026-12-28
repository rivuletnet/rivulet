import RivuletKit
import SwiftUI

/// A glyph as large as a symbol of the font it stands in.
public struct GlyphView: View {
    let glyph: Glyph
    let drawn: CGFloat?

    /// `drawn` is the side of the app's own outlines, where the font does not say it.
    public init(_ glyph: Glyph, drawn: CGFloat? = nil) {
        self.glyph = glyph
        self.drawn = drawn
    }

    public init(_ object: AppObject, drawn: CGFloat? = nil) { self.init(object.glyph, drawn: drawn) }

    public var body: some View {
        switch glyph {
        case .symbol(let name): Image(systemName: name)
        case .home, .nodes, .insight, .rules, .dns:
            let outline = NavigationGlyph(glyph)
            if let drawn {
                outline?.frame(width: drawn, height: drawn)
            } else {
                Image(systemName: Glyph.room).hidden().overlay { outline?.scale(Glyph.fill) }
            }
        }
    }
}

extension Glyph {
    /// The symbol whose room the app's outlines take, and how much of it: they leave a margin
    /// in their own square.
    fileprivate static let room = "circle", fill: CGFloat = 1.12

    /// It as an image, for what draws no views of its own: menus and tabs.
    @MainActor public var image: Image {
        guard let outline = NavigationGlyph(self) else {
            if case .symbol(let name) = self { return Image(systemName: name) }
            return Image(systemName: Self.room)
        }
        #if os(macOS)
        return Image(nsImage: outline.image(CGSize(width: 16, height: 16)))
        #else
        return outline.tabImage
        #endif
    }

    #if os(macOS)
    /// It as a symbol of that size and weight, to draw in AppKit.
    @MainActor package func image(_ size: CGFloat, _ weight: NSFont.Weight) -> NSImage? {
        let name = if case .symbol(let name) = self { name } else { Self.room }
        let symbol = NSImage(systemSymbolName: name, accessibilityDescription: nil)?
            .withSymbolConfiguration(.init(pointSize: size, weight: weight))
        guard let outline = NavigationGlyph(self), let symbol else { return symbol }
        return outline.image(symbol.size, fill: Self.fill)
    }
    #endif
}

#if os(macOS)
extension NavigationGlyph {
    @MainActor fileprivate func image(_ size: CGSize, fill: CGFloat = 1) -> NSImage {
        let image = NSImage(size: size, flipped: true) { rect in
            guard let context = NSGraphicsContext.current?.cgContext else { return false }
            let side = min(rect.width, rect.height) * (1 - fill) / 2
            context.addPath(path(in: rect.insetBy(dx: side, dy: side)).cgPath)
            context.fillPath()
            return true
        }
        image.isTemplate = true
        return image
    }
}
#endif

extension Label where Title == Text, Icon == GlyphView {
    public init(_ title: String, glyph: Glyph) {
        self.init { Text(title) } icon: { GlyphView(glyph) }
    }

    public init(_ title: String, object: AppObject) { self.init(title, glyph: object.glyph) }
}

extension Label where Title == Text, Icon == Image {
    /// In a menu.
    @MainActor public init(menu title: String, _ glyph: Glyph) {
        self.init { Text(title) } icon: { glyph.image }
    }

    @MainActor public init(menu title: String, _ object: AppObject) { self.init(menu: title, object.glyph) }
}

extension ContentUnavailableView where Label == SwiftUI.Label<Text, GlyphView>, Description == EmptyView, Actions == EmptyView {
    public init(_ title: String, object: AppObject) {
        self.init { SwiftUI.Label(title, object: object) } description: { EmptyView() } actions: { EmptyView() }
    }
}
