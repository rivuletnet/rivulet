import RivuletKit
import SwiftUI

/// An explanation the page does not show: a small ⓘ that opens it in a popover. For the
/// few things worth explaining at all; states and labels never go here.
public struct HelpTip: View {
    let text: String
    @State private var shown = false

    public init(_ text: String) {
        self.text = text
    }

    public var body: some View {
        Button {
            shown.toggle()
        } label: {
            Image(systemName: "info.circle").foregroundStyle(.secondary)
        }
        .buttonStyle(.borderless)
        .accessibilityLabel(L("说明"))
        .popover(isPresented: $shown) {
            Text(text)
                .font(.callout)
                .fixedSize(horizontal: false, vertical: true)
                .frame(width: 280, alignment: .leading)
                .padding(14)
                #if os(iOS)
                .presentationCompactAdaptation(.popover)
                #endif
        }
    }
}

/// A section header with a ⓘ after its title.
public struct HeaderWithTip: View {
    let title: String
    let tip: String

    public init(_ title: String, tip: String) {
        self.title = title
        self.tip = tip
    }

    public var body: some View {
        HStack(spacing: 4) {
            Text(title)
            HelpTip(tip)
        }
    }
}
