import RivuletControl
import RivuletKit
import SwiftUI

extension EnvironmentValues {
    @Entry var inHomeModule = false
    /// Under a chosen row: a card is a part of the pane rather than a surface of its own,
    /// with a heading of the pane's size.
    @Entry var inInspector = false
}

/// The home page's cards: white on the page's grey, a hairline edge and a faint shadow,
/// the title inside at the top left.
public struct HomeCard<Content: View>: View {
    var title: String?
    @ViewBuilder var content: Content

    public init(title: String? = nil, @ViewBuilder content: () -> Content) {
        self.title = title
        self.content = content()
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let title { CardTitle(title) }
            content
        }
        .padding(16)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(Theme.raised, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(Theme.line, lineWidth: 0.5))
        .shadow(color: Theme.shadow.opacity(0.04), radius: 2, y: 1)
    }
}

public struct CardTitle: View {
    let text: String
    public init(_ text: String) { self.text = text }

    public var body: some View {
        Text(text).font(.system(size: HomeMetrics.title, weight: .semibold)).foregroundStyle(Theme.t3).lineLimit(1)
    }
}

/// Shared inset and contrast treatment for the home groups.
public struct HomeModule: ViewModifier {
    public static let spacing: CGFloat = HomeMetrics.compact ? 14 : 12
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.colorScheme) private var scheme
    let verticalInset: CGFloat

    public func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: HomeMetrics.compact ? 22 : 18, style: .continuous)
        let increased = contrast == .increased
        content
            .environment(\.inHomeModule, true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, HomeMetrics.compact ? 16 : 20)
            .padding(.vertical, verticalInset)
            .background {
                shape.fill(Theme.homeCard)
                    .shadow(color: Theme.shadow.opacity(scheme == .light ? 0.045 : 0.11), radius: 5, y: 2)
            }
            .overlay {
                shape.strokeBorder(increased ? Theme.t4 : Theme.line.opacity(0.6), lineWidth: increased ? 1 : 0.5)
                    .allowsHitTesting(false)
            }
    }
}

extension View {
    public func homeModule(verticalInset: CGFloat = 14) -> some View {
        modifier(HomeModule(verticalInset: verticalInset))
    }
}

/// A plain button whose content gets a faint plate under the pointer, reaching a little
/// past its edges so the content stays where it was.
public struct HoverPlate: ButtonStyle {
    public init() {}

    public func makeBody(configuration: Configuration) -> some View {
        Plate(configuration: configuration)
    }

    struct Plate: View {
        let configuration: Configuration
        @State private var hovering = false

        public var body: some View {
            configuration.label
                .contentShape(Rectangle())
                .background {
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .fill(configuration.isPressed ? Theme.accent.opacity(0.14) : hovering ? Theme.fill : .clear)
                        .padding(.horizontal, -7).padding(.vertical, -4)
                }
                #if os(macOS)
                .onHover { hovering = $0 }
                #endif
        }
    }
}

/// The home page's sizes: a window's, and a phone's a step larger. `compact` lays a row's
/// figure over its bar and its words under its name, where a window has columns.
public enum HomeMetrics {
    #if os(iOS)
    public static let compact = true
    public static let title: CGFloat = 15
    public static let figure: CGFloat = 20
    public static let small: CGFloat = 12
    public static let row: CGFloat = 15
    public static let legend: CGFloat = 13
    public static let rowHeight: CGFloat = 40
    #else
    public static let compact = false
    public static let title: CGFloat = 13
    public static let figure: CGFloat = 17
    public static let small: CGFloat = 11
    public static let row: CGFloat = 12.5
    public static let legend: CGFloat = 12
    public static let rowHeight: CGFloat = 28
    #endif
}

extension Font {
    /// The Mac's point size, or the phone's text style, which follows the reader's own size.
    package static func overview(_ size: CGFloat, _ style: Font.TextStyle, weight: Font.Weight = .regular) -> Font {
        #if os(macOS)
        .system(size: size, weight: weight)
        #else
        .system(style, weight: weight)
        #endif
    }
}
