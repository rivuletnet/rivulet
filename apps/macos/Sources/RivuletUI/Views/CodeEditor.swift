import AppKit
import SwiftUI

/// The configuration's text as an editor: monospaced, plain text, line numbers in a gutter,
/// JSONC colours (comments, keys, strings, numbers), and a way to jump to a line.
struct CodeEditor: NSViewRepresentable {
    @Binding var text: String
    var editable = true
    var findRequest = 0
    /// Set to a line number to select that line; cleared once done.
    @Binding var jump: Int?

    func makeCoordinator() -> Coordinator { Coordinator(text: $text) }

    func makeNSView(context: Context) -> NSScrollView {
        let scroll = NSTextView.scrollableTextView()
        guard let view = scroll.documentView as? NSTextView else { return scroll }
        view.isRichText = false
        view.usesFindBar = true
        view.isIncrementalSearchingEnabled = true
        view.allowsUndo = true
        view.isAutomaticQuoteSubstitutionEnabled = false
        view.isAutomaticDashSubstitutionEnabled = false
        view.isAutomaticTextReplacementEnabled = false
        view.isAutomaticSpellingCorrectionEnabled = false
        view.isContinuousSpellCheckingEnabled = false
        view.smartInsertDeleteEnabled = false
        view.font = Coordinator.font
        view.textContainerInset = NSSize(width: 6, height: 10)
        view.drawsBackground = false
        view.delegate = context.coordinator
        view.string = text
        scroll.drawsBackground = false
        scroll.hasVerticalRuler = true
        scroll.rulersVisible = true
        scroll.verticalRulerView = LineNumbers(textView: view)
        context.coordinator.view = view
        context.coordinator.highlight()
        return scroll
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        guard let view = context.coordinator.view else { return }
        view.isEditable = editable
        context.coordinator.text = $text
        if context.coordinator.findRequest != findRequest {
            context.coordinator.findRequest = findRequest
            DispatchQueue.main.async { [weak view] in
                guard let view else { return }
                view.window?.makeFirstResponder(view)
                let item = NSMenuItem()
                item.tag = NSTextFinder.Action.showFindInterface.rawValue
                view.performFindPanelAction(item)
            }
        }
        if !view.string.utf8.elementsEqual(text.utf8) {
            view.breakUndoCoalescing()
            view.undoManager?.removeAllActions(withTarget: view)
            view.string = text
            context.coordinator.highlight()
        }
        if let line = jump {
            context.coordinator.select(line: line)
            DispatchQueue.main.async { jump = nil }
        }
    }

    @MainActor
    final class Coordinator: NSObject, NSTextViewDelegate {
        static let font = NSFont.monospacedSystemFont(ofSize: 12, weight: .regular)
        var text: Binding<String>
        var findRequest = 0
        weak var view: NSTextView?

        init(text: Binding<String>) { self.text = text }

        func textDidChange(_ notification: Notification) {
            guard let view else { return }
            text.wrappedValue = view.string
            highlight()
            view.enclosingScrollView?.verticalRulerView?.needsDisplay = true
        }

        func select(line: Int) {
            guard let view else { return }
            let s = view.string as NSString
            var location = 0
            var n = 1
            while n < line, location < s.length {
                location = NSMaxRange(s.lineRange(for: NSRange(location: location, length: 0)))
                n += 1
            }
            let range = s.lineRange(for: NSRange(location: min(location, s.length), length: 0))
            view.window?.makeFirstResponder(view)
            view.setSelectedRange(range)
            view.scrollRangeToVisible(range)
            view.showFindIndicator(for: range)
        }

        func highlight() {
            guard let storage = view?.textStorage else { return }
            let s = storage.string
            let all = NSRange(location: 0, length: storage.length)
            storage.beginEditing()
            storage.setAttributes([.font: Self.font, .foregroundColor: NSColor.labelColor], range: all)
            // Keep typing responsive for very large, generated profiles.
            if s.utf8.count <= 512 * 1024 {
                JSONCTokens.each(in: s) { kind, range in
                    let color: NSColor = switch kind {
                    case .comment: .tertiaryLabelColor
                    case .key: NSColor(Theme.codeKey)
                    case .string: NSColor(Theme.codeString)
                    case .literal: NSColor(Theme.codeNumber)
                    }
                    storage.addAttribute(.foregroundColor, value: color, range: range)
                }
            }
            storage.endEditing()
        }
    }
}

/// Line numbers beside the editor.
final class LineNumbers: NSRulerView {
    init(textView: NSTextView) {
        super.init(scrollView: textView.enclosingScrollView, orientation: .verticalRuler)
        clientView = textView
        ruleThickness = 40
        // Otherwise the ruler fills its background and edge past the editor, over the page above.
        clipsToBounds = true
        NotificationCenter.default.addObserver(
            forName: NSView.boundsDidChangeNotification, object: textView.enclosingScrollView?.contentView, queue: .main
        ) { [weak self] _ in MainActor.assumeIsolated { self?.needsDisplay = true } }
    }

    required init(coder: NSCoder) { fatalError("not used") }

    override func drawHashMarksAndLabels(in rect: NSRect) {
        guard let view = clientView as? NSTextView, let layout = view.layoutManager, let container = view.textContainer else { return }
        let s = view.string as NSString
        let visible = view.visibleRect
        let glyphs = layout.glyphRange(forBoundingRect: visible, in: container)
        let chars = layout.characterRange(forGlyphRange: glyphs, actualGlyphRange: nil)
        var line = 1
        s.enumerateSubstrings(in: NSRange(location: 0, length: chars.location), options: [.byLines, .substringNotRequired]) { _, _, _, _ in
            line += 1
        }
        let attrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedDigitSystemFont(ofSize: 10, weight: .regular), .foregroundColor: NSColor.tertiaryLabelColor,
        ]
        var index = chars.location
        while index < NSMaxRange(chars) {
            let lineRange = s.lineRange(for: NSRange(location: index, length: 0))
            let glyph = layout.glyphRange(forCharacterRange: NSRange(location: lineRange.location, length: 0), actualCharacterRange: nil)
            let frag = layout.lineFragmentRect(forGlyphAt: glyph.location, effectiveRange: nil)
            let y = frag.minY + view.textContainerInset.height - visible.minY
            let label = "\(line)" as NSString
            let size = label.size(withAttributes: attrs)
            label.draw(at: NSPoint(x: ruleThickness - size.width - 6, y: y + (frag.height - size.height) / 2), withAttributes: attrs)
            line += 1
            index = NSMaxRange(lineRange)
        }
    }
}
