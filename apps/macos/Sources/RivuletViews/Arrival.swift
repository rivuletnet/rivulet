import RivuletKit
import SwiftUI

extension View {
    /// A block of the home page, the `order`th from its top: with the page's first figures it fades
    /// in and comes up a little, after those above it. A page opened again has it there at once.
    package func arrives(_ order: Int, in model: WindowModel) -> some View {
        modifier(Arrival(order: order, coming: model.home != .there))
    }
}

/// One stage of a page takes the other's place: what leaves is gone first, or the words of one
/// would stand in the other.
extension AnyTransition {
    private static var leaving: AnyTransition { .opacity.animation(.smooth(duration: 0.12)) }
    /// The figures, whose blocks come in by themselves (`arrives`).
    package static var homeFigures: AnyTransition { .asymmetric(insertion: .identity, removal: leaving) }
    /// What stands there without them, and anything else that stands in one place in turn.
    package static var inTurn: AnyTransition {
        .asymmetric(insertion: .opacity.animation(.smooth(duration: 0.2).delay(0.1)), removal: leaving)
    }
    /// A picture over another: the one below stays until it is covered, or both would be faint.
    package static var over: AnyTransition {
        .asymmetric(insertion: .opacity, removal: .opacity.animation(.smooth(duration: 0.2).delay(0.08)))
    }
}

private struct Arrival: ViewModifier {
    let order: Int
    @State private var there: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    init(order: Int, coming: Bool) {
        self.order = order
        _there = State(initialValue: !coming)
    }

    func body(content: Content) -> some View {
        content
            .opacity(there ? 1 : 0)
            .offset(y: there || reduceMotion ? 0 : 8)
            .onAppear {
                withAnimation(.smooth(duration: 0.24).delay(Double(order) * 0.04)) { there = true }
            }
    }
}
