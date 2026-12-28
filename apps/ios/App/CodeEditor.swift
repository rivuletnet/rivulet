import SwiftUI
import RivuletKit
import RivuletViews
import UIKit

/// The configuration's text as an editor, as on the Mac: monospaced plain text with JSONC
/// colours (comments, keys, strings, numbers) and a way to jump to a line. No line
/// numbers: a phone has no room for the gutter, and a problem's line is one tap away.
struct CodeEditor: UIViewRepresentable {
    @Binding var text: String
    var editable = true
    /// Set to a line number to select that line; cleared once done.
    @Binding var jump: Int?

    func makeCoordinator() -> Coordinator { Coordinator(text: $text) }

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.font = Coordinator.font
        view.autocapitalizationType = .none
        view.autocorrectionType = .no
        view.spellCheckingType = .no
        view.smartQuotesType = .no
        view.smartDashesType = .no
        view.smartInsertDeleteType = .no
        view.keyboardType = .asciiCapable
        view.backgroundColor = .clear
        view.textContainerInset = UIEdgeInsets(top: 10, left: 10, bottom: 10, right: 10)
        view.alwaysBounceVertical = true
        view.keyboardDismissMode = .interactive
        view.delegate = context.coordinator
        view.text = text
        context.coordinator.view = view
        context.coordinator.highlight()
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {
        view.isEditable = editable
        if view.text != text {
            view.text = text
            context.coordinator.highlight()
        }
        if let line = jump {
            context.coordinator.select(line: line)
            DispatchQueue.main.async { jump = nil }
        }
    }

    @MainActor
    final class Coordinator: NSObject, UITextViewDelegate {
        static let font = UIFont.monospacedSystemFont(ofSize: 12, weight: .regular)
        var text: Binding<String>
        weak var view: UITextView?

        init(text: Binding<String>) { self.text = text }

        func textViewDidChange(_ view: UITextView) {
            text.wrappedValue = view.text
            highlight()
        }

        func select(line: Int) {
            guard let view else { return }
            let s = view.text as NSString
            var location = 0
            var n = 1
            while n < line, location < s.length {
                location = NSMaxRange(s.lineRange(for: NSRange(location: location, length: 0)))
                n += 1
            }
            let range = s.lineRange(for: NSRange(location: min(location, s.length), length: 0))
            view.becomeFirstResponder()
            view.selectedRange = range
            view.scrollRangeToVisible(range)
        }

        /// JSONC colours, as on the Mac: comments grey, keys accent, string values and
        /// numbers their own.
        func highlight() {
            guard let view else { return }
            let storage = view.textStorage
            let s = storage.string
            let all = NSRange(location: 0, length: (s as NSString).length)
            let selection = view.selectedRange
            storage.beginEditing()
            storage.setAttributes([.font: Self.font, .foregroundColor: UIColor.label], range: all)
            JSONCTokens.each(in: s) { kind, range in
                let color: UIColor = switch kind {
                case .comment: .tertiaryLabel
                case .key: UIColor(Theme.codeKey)
                case .string: UIColor(Theme.codeString)
                case .literal: UIColor(Theme.codeNumber)
                }
                storage.addAttribute(.foregroundColor, value: color, range: range)
            }
            storage.endEditing()
            view.selectedRange = selection
            view.typingAttributes = [.font: Self.font, .foregroundColor: UIColor.label]
        }
    }
}
