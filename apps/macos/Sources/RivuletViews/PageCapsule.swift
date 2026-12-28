import RivuletKit
import SwiftUI

/// Something said at the foot of a page.
package struct PageCapsule: View {
    let text: String
    let symbol: String
    let color: Color
    private var undo: (() -> Void)?
    private var undoing = ""

    package init(done text: String, undo: (() -> Void)? = nil, undoing: String = "") {
        self.init(text: text, symbol: "checkmark.circle.fill", color: Theme.ok)
        self.undo = undo
        self.undoing = undoing
    }
    package init(failed text: String) { self.init(text: text, symbol: "xmark.octagon.fill", color: Theme.danger) }

    private init(text: String, symbol: String, color: Color) {
        self.text = text
        self.symbol = symbol
        self.color = color
    }

    package var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Image(systemName: symbol).foregroundStyle(color).accessibilityHidden(true)
                Text(text).foregroundStyle(Theme.t1).lineLimit(4)
            }
            .accessibilityElement(children: .combine)
            if let undo {
                Button(undoing, action: undo).fontWeight(.medium).foregroundStyle(Theme.accentText)
                    .padding(.leading, 8).contentShape(Rectangle().inset(by: -14)).buttonStyle(.plain)
            }
        }
        .font(HomeMetrics.compact ? .subheadline : .body).padding(.horizontal, 16).padding(.vertical, 11)
        .workspaceGlass(RoundedRectangle(cornerRadius: 22, style: .continuous))
        .padding(.horizontal, 16).padding(.vertical, 8)
    }
}

/// What was just ``Said``, whichever page shows: of two windows, in the one in use.
package struct SaidLayer: View {
    let said: Said
    #if os(macOS)
    @Environment(\.controlActiveState) private var window
    private var beside: Bool { window == .active }
    #else
    private let beside = false
    #endif

    package init(said: Said) { self.said = said }

    package var body: some View {
        ZStack {
            if let word = said.word, !beside {
                Group {
                    if word.failed { PageCapsule(failed: word.text) } else {
                        PageCapsule(done: word.text, undo: word.undoable ? { said.takeBack() } : nil, undoing: word.undoing)
                    }
                }.transition(.opacity)
            }
        }
        .animation(.snappy, value: said.word)
    }
}
