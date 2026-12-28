import RivuletKit
import SwiftUI

/// The same 24-unit outlines as RivuletIcons on Android. Selection uses the platform tint.
public enum NavigationGlyph: Int, Shape, CaseIterable {
    case home, nodes, insight, rules, dns, more

    public init?(_ glyph: Glyph) {
        switch glyph {
        case .symbol: return nil
        case .home: self = .home
        case .nodes: self = .nodes
        case .insight: self = .insight
        case .rules: self = .rules
        case .dns: self = .dns
        }
    }

    public func path(in rect: CGRect) -> Path {
        var p = Path()
        func move(_ x: CGFloat, _ y: CGFloat) { p.move(to: CGPoint(x: x, y: y)) }
        func line(_ x: CGFloat, _ y: CGFloat) { p.addLine(to: CGPoint(x: x, y: y)) }
        func curve(_ cx: CGFloat, _ cy: CGFloat, _ x: CGFloat, _ y: CGFloat) {
            p.addQuadCurve(to: CGPoint(x: x, y: y), control: CGPoint(x: cx, y: cy))
        }
        func circle(_ x: CGFloat, _ y: CGFloat, _ r: CGFloat) {
            p.addEllipse(in: CGRect(x: x - r, y: y - r, width: 2 * r, height: 2 * r))
        }
        switch self {
        case .home:
            // The app's own waves, as the menu bar has them (`MenuBarImage`).
            for y: CGFloat in [6.3, 12, 17.7] {
                move(2, y)
                p.addCurve(to: CGPoint(x: 9.35, y: y + 1.1), control1: CGPoint(x: 4.65, y: y - 1.74), control2: CGPoint(x: 6.7, y: y + 1.1))
                p.addCurve(to: CGPoint(x: 17.15, y: y - 1.57), control1: CGPoint(x: 12.3, y: y + 1.1), control2: CGPoint(x: 14.15, y: y - 1.57))
                p.addCurve(to: CGPoint(x: 22, y: y), control1: CGPoint(x: 18.95, y: y - 1.57), control2: CGPoint(x: 20.55, y: y - 0.74))
            }
        case .nodes:
            circle(12, 5.5, 2.8)
            circle(5.5, 18, 2.8)
            circle(18.5, 18, 2.8)
            move(10.7, 8)
            line(6.8, 15.5)
            move(13.3, 8)
            line(17.2, 15.5)
            move(8.3, 18)
            line(15.7, 18)
        case .insight:
            move(2, 12.5)
            line(6.5, 12.5)
            line(10, 4.5)
            line(14, 19.5)
            line(17.5, 11.5)
            line(22, 11.5)
        case .rules:
            circle(8.5, 7.5, 2.7)
            circle(15.5, 16.5, 2.7)
            move(3, 7.5)
            line(5.8, 7.5)
            move(11.2, 7.5)
            line(21, 7.5)
            move(3, 16.5)
            line(12.8, 16.5)
            move(18.2, 16.5)
            line(21, 16.5)
        case .dns:
            // Not `character.magnify`, which draws another letter in every language.
            circle(10.6, 10.6, 7.9)
            move(16.4, 16.4)
            line(21.2, 21.2)
            move(7.6, 14)
            line(10.6, 6.8)
            line(13.6, 14)
            move(8.6, 11.8)
            line(12.6, 11.8)
        case .more:
            for x: CGFloat in [5, 12, 19] { circle(x, 12, 1.65) }
        }
        if self != .more {
            p = p.strokedPath(StrokeStyle(lineWidth: 1.85, lineCap: .round, lineJoin: .round))
        }
        let scale = min(rect.width, rect.height) / 24
        return p.applying(CGAffineTransform(translationX: rect.midX - 12 * scale, y: rect.midY - 12 * scale)
            .scaledBy(x: scale, y: scale))
    }

    #if os(iOS)
    // Native tab items extract an Image from the label.
    @MainActor private static let tabs = allCases.map { glyph in
        let size = CGSize(width: 24, height: 24)
        let image = UIGraphicsImageRenderer(size: size).image { context in
            context.cgContext.addPath(glyph.path(in: CGRect(origin: .zero, size: size)).cgPath)
            context.cgContext.fillPath()
        }
        return Image(uiImage: image).renderingMode(.template)
    }

    @MainActor public var tabImage: Image { Self.tabs[rawValue] }
    #endif
}
