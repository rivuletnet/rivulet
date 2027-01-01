import SwiftUI

/// Puts a configuration to use, and tells in its place that it is being done and that it is.
struct UseButton: View {
    let using: Bool
    let used: Bool
    let action: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private enum Line: CaseIterable { case use, using, used }

    var body: some View {
        let shown: Line = using ? .using : used ? .used : .use
        Button(action: action) {
            // As wide as the widest of them, so nothing beside it moves. One line pushes the
            // other out: the two are never read through each other.
            ZStack {
                ForEach(Line.allCases, id: \.self) { words($0) }.hidden()
                words(shown).id(shown).transition(.push(from: .bottom))
            }
            .clipped()
            .animation(reduceMotion ? nil : .smooth(duration: 0.24), value: shown)
        }
        .allowsHitTesting(!using && !used)
        .accessibilityLabel(using ? L("正在切换") : used ? L("使用中") : L("使用这份配置"))
    }

    @ViewBuilder private func words(_ line: Line) -> some View {
        switch line {
        case .use: Text(L("使用这份配置"))
        case .using:
            HStack(spacing: 6) {
                ProgressView().controlSize(.mini)
                Text(L("正在切换"))
            }
        case .used:
            HStack(spacing: 5) {
                Image(systemName: "checkmark").fontWeight(.semibold)
                Text(L("使用中"))
            }
        }
    }
}
