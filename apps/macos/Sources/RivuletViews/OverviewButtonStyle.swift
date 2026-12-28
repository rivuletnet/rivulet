import SwiftUI

/// Feedback belongs to the control under the pointer. Live readings and the
/// neighbouring controls keep their positions while a detail is presented.
package struct OverviewButtonStyle: ButtonStyle {
    let presented: Bool
    let horizontalInset: CGFloat
    let verticalInset: CGFloat

    package init(presented: Bool = false, horizontalInset: CGFloat = -6, verticalInset: CGFloat = 0) {
        self.presented = presented
        self.horizontalInset = horizontalInset
        self.verticalInset = verticalInset
    }

    package func makeBody(configuration: Configuration) -> some View {
        Response(configuration: configuration, presented: presented,
                 horizontalInset: horizontalInset, verticalInset: verticalInset)
    }

    private struct Response: View {
        let configuration: ButtonStyleConfiguration
        let presented: Bool
        let horizontalInset: CGFloat
        let verticalInset: CGFloat
        @Environment(\.accessibilityReduceMotion) private var reduceMotion
        @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
        @Environment(\.colorSchemeContrast) private var contrast
        @Environment(\.isEnabled) private var enabled
        @State private var hovering = false

        var body: some View {
            let pressed = enabled && configuration.isPressed
            let visible = presented || pressed || (enabled && hovering)
            configuration.label
                .background {
                    ZStack {
                        if visible {
                            surface(pressed: pressed)
                                .padding(.horizontal, horizontalInset)
                                .padding(.vertical, verticalInset)
                                .transition(.opacity)
                        }
                    }
                    .allowsHitTesting(false)
                    .animation(reduceMotion ? nil : .easeOut(duration: 0.11), value: visible)
                }
                .animation(reduceMotion ? nil : .smooth(duration: pressed ? 0.09 : 0.17)) { label in
                    label.scaleEffect(
                        x: pressed && !reduceMotion ? 0.988 : 1,
                        y: pressed && !reduceMotion ? 0.955 : 1)
                }
                .opacity(enabled ? 1 : 0.5)
                // Keep hit testing on the original footprint, including during a drag out.
                .contentShape(Rectangle())
                .onHover { hovering = $0 }
        }

        private func surface(pressed: Bool) -> some View {
            let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
            return shape
                .fill(Theme.fill.opacity(pressed ? 1 : 0.7))
                .background {
                    if reduceTransparency || pressed {
                        shape.fill(Theme.raised2)
                    } else {
                        shape.fill(.thinMaterial)
                            .overlay {
                                shape.fill(LinearGradient(
                                    colors: [.clear, Theme.accent.opacity(0.022)],
                                    startPoint: .top, endPoint: .bottom))
                            }
                    }
                }
                .overlay {
                    if contrast == .increased {
                        shape.strokeBorder(.primary.opacity(0.55), lineWidth: 1)
                    }
                }
        }
    }
}
