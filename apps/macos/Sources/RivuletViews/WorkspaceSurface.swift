import SwiftUI

/// Glass composites in the window server. The Mac's bitmap renderer turns this on once,
/// before creating any windows, and draws the solid surfaces instead.
@MainActor
package enum GlassRendering {
    package static var offscreen = false
}

/// Keep the title bar continuous across pages. Let the color recede sooner behind dense content.
/// Its colors and how far they reach are the gradient setting's (`WashSetting`).
package struct WorkspaceBackground: View {
    package enum Style { case overview, directory, toolbar }
    let style: Style
    let wash: WashSetting

    package init(style: Style, wash: WashSetting = .shared) {
        self.style = style
        self.wash = wash
    }

    package var body: some View {
        Group {
            if style == .toolbar {
                // The color stops at the page controls even in a very tall window.
                wash[.page].overlay(alignment: .top) {
                    LinearGradient(colors: [wash[.overviewTop].opacity(0.76), .clear],
                                   startPoint: .top, endPoint: .bottom)
                        .frame(height: 146 * wash.reach)
                }
            } else {
                backdrop(subdued: style == .directory)
            }
        }
        .allowsHitTesting(false).accessibilityHidden(true)
    }

    /// How far down the home page the colors of its middle and its foot are.
    fileprivate static let middle = 0.38, base = 0.74

    private func backdrop(subdued: Bool) -> some View {
        GeometryReader { geometry in
            let span = max(geometry.size.width, geometry.size.height)
            ZStack {
                LinearGradient(
                    stops: [
                        .init(color: wash[.overviewTop], location: 0),
                        .init(color: wash[.overviewMiddle], location: min((subdued ? 0.27 : Self.middle) * wash.reach, 1)),
                        .init(color: wash[.overviewBase], location: min((subdued ? 0.58 : Self.base) * wash.reach, 1)),
                    ], startPoint: .top, endPoint: .bottom)
                if !wash.plain {
                    RadialGradient(colors: [subdued ? wash[.glowDownQuiet] : wash[.glowDown], .clear],
                                   center: UnitPoint(x: 0.05, y: 0.36), startRadius: 0, endRadius: span * 0.64)
                    RadialGradient(colors: [subdued ? wash[.glowUpQuiet] : wash[.glowUp], .clear],
                                   center: UnitPoint(x: 1.04, y: 0.46), startRadius: 0, endRadius: span * 0.56)
                }
            }
        }
    }
}

/// The page's gradient carried on over the Mac's sidebar: as strong at the top as the home page
/// beside it, and gone where that one ends. It lies on the system's material, which stays seen.
package struct SidebarWash: View {
    let wash: WashSetting

    package init(wash: WashSetting = .shared) {
        self.wash = wash
    }

    package var body: some View {
        LinearGradient(
            stops: [
                .init(color: wash[.sidebarTop], location: 0),
                .init(color: wash[.sidebarMiddle], location: min(WorkspaceBackground.middle * wash.reach, 1)),
                .init(color: .clear, location: min(WorkspaceBackground.base * wash.reach, 1)),
            ], startPoint: .top, endPoint: .bottom)
            .allowsHitTesting(false).accessibilityHidden(true)
    }
}

/// A row of a list over the workspace's colour: neutral, no glass.
package struct WorkspaceRow: View {
    @Environment(\.colorScheme) private var scheme
    @Environment(\.accessibilityReduceTransparency) private var opaque
    @Environment(\.colorSchemeContrast) private var contrast

    package init() {}

    package var body: some View {
        if opaque || contrast == .increased { Theme.raised }
        else { Theme.onAccent.opacity(scheme == .dark ? 0.06 : 0.74) }
    }
}

/// A grouped form whose rows let the workspace's colour through on a phone. On the Mac it is
/// the system's own.
package struct WorkspaceForm<Content: View>: View {
    @ViewBuilder let content: Content
    #if os(iOS)
    @Environment(\.editorStartsAtBottom) private var startsAtBottom
    #endif

    package init(@ViewBuilder content: () -> Content) {
        self.content = content()
    }

    package var body: some View {
        #if os(iOS)
        ScrollViewReader { page in
            Form {
                Group { content }.listRowBackground(WorkspaceRow())
                if startsAtBottom {
                    Section { Color.clear.frame(height: 1).listRowBackground(Color.clear).id("end") }
                }
            }
            .formStyle(.grouped)
            .task {
                guard startsAtBottom else { return }
                try? await Task.sleep(for: .seconds(1))
                page.scrollTo("end", anchor: .bottom)
            }
        }
        #else
        Form { content }.formStyle(.grouped)
        #endif
    }
}

extension View {
    #if os(iOS)
    /// A page of lists or forms over the workspace's colour.
    package func workspacePage(_ style: WorkspaceBackground.Style = .directory) -> some View {
        scrollContentBackground(.hidden)
            .background { WorkspaceBackground(style: style).ignoresSafeArea() }
    }
    #endif

    package func workspaceControlBar() -> some View {
        foregroundStyle(Theme.t2)
            .padding(.leading, 4).padding(.trailing, 6).padding(.vertical, 3)
            .workspaceGlass(Capsule())
    }

    package func workspaceGlass<S: InsettableShape>(_ shape: S, interactive: Bool = false) -> some View {
        modifier(WorkspaceGlass(shape: shape, interactive: interactive))
    }
}

/// A single piece of glass, with a moving selection inside it.
package struct WorkspaceSegments<Value: Hashable, Label: View>: View {
    let title: String
    let options: [Value]
    @Binding var selection: Value
    let inset: CGFloat
    @ViewBuilder let label: (Value, Bool) -> Label
    @Namespace private var indicator
    @FocusState private var focused: Value?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.layoutDirection) private var direction

    package init(
        title: String, options: [Value], selection: Binding<Value>, inset: CGFloat = 3,
        @ViewBuilder label: @escaping (Value, Bool) -> Label
    ) {
        self.title = title
        self.options = options
        _selection = selection
        self.inset = inset
        self.label = label
    }

    package var body: some View {
        HStack(spacing: 0) {
            ForEach(options, id: \.self) { item in
                let active = item == selection
                Button {
                    if !active { selection = item }
                } label: {
                    label(item, active)
                        .foregroundStyle(active ? Theme.t1 : Theme.t2)
                        .matchedGeometryEffect(id: item, in: indicator)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .focused($focused, equals: item)
                .accessibilityAddTraits(active ? .isSelected : [])
            }
        }
        // Under all the words, those it passes on its way too.
        .background {
            if options.contains(selection) { SegmentSelection().matchedGeometryEffect(id: selection, in: indicator, isSource: false) }
        }
        .font(.system(size: 12.5, weight: .medium))
        .lineLimit(1).padding(inset)
        .workspaceGlass(Capsule(), interactive: true)
        .animation(reduceMotion ? nil : .smooth(duration: 0.21), value: selection)
        .fixedSize()
        .accessibilityElement(children: .contain).accessibilityLabel(title)
        .onKeyPress(keys: [.leftArrow, .rightArrow]) { key in
            guard key.modifiers.isDisjoint(with: [.command, .control, .option, .shift]),
                  let focused, let index = options.firstIndex(of: focused) else { return .ignored }
            let forward = (key.key == .rightArrow) == (direction == .leftToRight)
            let next = index + (forward ? 1 : -1)
            guard options.indices.contains(next) else { return .ignored }
            self.focused = options[next]
            selection = options[next]
            return .handled
        }
    }
}

package struct CountedSegment: View {
    let title: String
    /// Nil while it is not known, which leaves its place.
    let count: Int?
    let active: Bool
    /// Of the count, where it says something by itself.
    let color: Color?

    package init(title: String, count: Int?, active: Bool, color: Color? = nil) {
        self.title = title
        self.count = count
        self.active = active
        self.color = color
    }

    package var body: some View {
        HStack(spacing: 5) {
            Text(title)
            Text(String(count ?? 0))
                .font(.system(size: 12).monospacedDigit())
                .foregroundStyle(color ?? (active ? Theme.accentText : Theme.t3))
                .opacity(count == nil ? 0 : 1).accessibilityHidden(count == nil)
        }
        .padding(.horizontal, 11).frame(height: 28)
    }
}

private struct SegmentSelection: View {
    @Environment(\.colorScheme) private var scheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.accessibilityReduceTransparency) private var opaque

    var body: some View {
        let solid = opaque || contrast == .increased || GlassRendering.offscreen
        Capsule()
            .fill(solid ? Theme.toolbarSelection : Theme.onAccent.opacity(scheme == .dark ? 0.19 : 0.85))
            .overlay(Capsule().strokeBorder(
                contrast == .increased ? Theme.accentText : Theme.onAccent.opacity(0.22),
                lineWidth: contrast == .increased ? 1.5 : 0.6))
            .shadow(color: Theme.shadow.opacity(scheme == .dark ? 0.13 : 0.08), radius: 1.5, y: 1)
    }
}

private struct WorkspaceGlass<S: InsettableShape>: ViewModifier {
    let shape: S
    let interactive: Bool
    @Environment(\.accessibilityReduceTransparency) private var opaque
    @Environment(\.colorSchemeContrast) private var contrast

    func body(content: Content) -> some View {
        if opaque || contrast == .increased || GlassRendering.offscreen {
            content.background(Theme.homeCard, in: shape)
                .overlay {
                    shape.strokeBorder(Color.primary.opacity(contrast == .increased ? 0.38 : 0.11), lineWidth: 1)
                        .allowsHitTesting(false)
                }
        } else {
            content.glassEffect(interactive ? .regular.interactive() : .regular, in: shape)
        }
    }
}

/// Only the current row in each navigation column gets a glass layer.
package struct SidebarSelection: View {
    @Environment(\.colorScheme) private var scheme
    @Environment(\.accessibilityReduceTransparency) private var opaque
    @Environment(\.colorSchemeContrast) private var contrast

    package init() {}

    package var body: some View {
        let dark = scheme == .dark
        let shape = RoundedRectangle(cornerRadius: 9, style: .continuous)
        if opaque || contrast == .increased || GlassRendering.offscreen {
            shape.fill(Theme.selected)
                .overlay(shape.strokeBorder(
                    contrast == .increased ? Theme.accentText : Theme.onAccent.opacity(dark ? 0.085 : 0.5),
                    lineWidth: contrast == .increased ? 1 : 0.65))
                .shadow(color: Theme.shadow.opacity(dark ? 0.18 : 0.075), radius: 2, y: 1)
        } else {
            shape.fill(dark ? Theme.accent.opacity(0.10) : Theme.onAccent.opacity(0.49))
                .glassEffect(.regular, in: shape)
        }
    }
}

/// The secondary label material otherwise dims twice on top of glass.
package struct OverviewCaption: ShapeStyle {
    package init() {}

    package func resolve(in environment: EnvironmentValues) -> Color {
        if environment.colorSchemeContrast == .increased { return .primary }
        return Color.primary.opacity(environment.colorScheme == .dark ? 0.67 : 0.63)
    }
}
