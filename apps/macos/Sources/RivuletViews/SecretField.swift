import RivuletKit
import SwiftUI

extension EnvironmentValues {
    /// Secrets start out shown, for screenshots.
    @Entry public var secretsShown = false
}

/// A line of text kept masked until its eye is tapped. The text gives way to the eye: however
/// long it is, shown or masked, it stays on one line and the eye at the end of the row. What
/// cannot be changed takes the lines it needs instead, having no cursor to read along with.
package struct SecretField: View {
    let label: Text
    @Binding var text: String
    var prompt: Text?
    /// What the eye shows, where no label in front of the row says it.
    var subject = ""
    /// Whether it can be typed in.
    private var writes = true
    @State private var revealed: Bool?
    @Environment(\.secretsShown) private var shown

    package init(_ label: Text, text: Binding<String>, prompt: Text? = nil, subject: String = "") {
        self.label = label
        _text = text
        self.prompt = prompt
        self.subject = subject
    }

    package init(shown text: String) {
        label = Text(verbatim: "")
        _text = .constant(text)
        writes = false
    }

    package var body: some View {
        let open = revealed ?? shown
        let action = (open ? L("遮住") : L("显示")) + subject
        HStack {
            Group {
                if !writes {
                    Group {
                        if open { Text(verbatim: text).textSelection(.enabled) } else { Text(verbatim: String(repeating: "•", count: 12)).accessibilityHidden(true) }
                    }
                    .frame(maxWidth: .infinity, alignment: .trailing).multilineTextAlignment(.trailing)
                } else if open { TextField(text: $text, prompt: prompt) { label } }
                else { SecureField(text: $text, prompt: prompt) { label } }
            }
            .lineLimit(writes || !open ? 1 : nil)
            // A form's row goes by the width its content would like, and stacks a long text
            // under its label.
            .frame(idealWidth: 120, maxWidth: .infinity)
            Button { revealed = !open } label: {
                Image(systemName: open ? "eye.slash" : "eye")
            }
            .buttonStyle(.borderless)
            .fixedSize()
            .accessibilityLabel(action)
            .help(action)
        }
    }
}
