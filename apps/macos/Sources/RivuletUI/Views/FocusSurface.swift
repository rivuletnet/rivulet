import SwiftUI

/// Shared window surfaces for the two editors and their accessory panels.
struct FocusSurface: ViewModifier {
    @Environment(\.colorSchemeContrast) private var contrast
    var panel = false

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: panel ? 18 : 15, style: .continuous)
        content
            .background {
                shape.fill(panel ? Theme.panel : Theme.raised)
            }
            .clipShape(shape)
            // A panel is told from what is beside it by its ground.
            .overlay(shape.strokeBorder(contrast == .increased ? Color.secondary : panel ? .clear : Theme.line, lineWidth: 0.5)
                .allowsHitTesting(false))
            .shadow(color: Theme.shadow.opacity(panel ? 0.06 : 0.04), radius: panel ? 10 : 6, y: 2)
    }
}

extension View {
    func editorPanel() -> some View {
        modifier(FocusSurface(panel: true))
            .padding(.vertical, 14).padding(.trailing, 14)
            .transition(PanelSlide())
    }
}

/// In from the side and out again, or only fading where motion is to be less.
private struct PanelSlide: Transition {
    func body(content: Content, phase: TransitionPhase) -> some View { content.modifier(Slid(away: !phase.isIdentity)) }

    private struct Slid: ViewModifier {
        let away: Bool
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        func body(content: Content) -> some View {
            content.visualEffect { [reduceMotion] view, geo in view.offset(x: away && !reduceMotion ? geo.size.width : 0) }.opacity(away ? 0 : 1)
        }
    }
}
