import AppKit
import RivuletKit
import SwiftUI

/// What lies between two rules that do not stand together: what the author wrote below the upper
/// ones, close under them, the divider and a space, and what they wrote above the lower ones,
/// close over them. Written where it shows.
struct RuleSeam: View {
    /// What the field and its buttons reach past the words to either side.
    static let room: CGFloat = 3
    let model: RulesModel
    let seam: RuleLayout.Seam

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            line(.below, seam.below).padding(.bottom, seam.below == nil ? 0 : 10)
            if seam.below != nil, seam.at < model.list.count { Divider() }
            line(.above, seam.above).padding(.top, seam.at == 0 ? 7 : seam.above == nil && model.noting?.at != seam.at ? 0 : 18)
        }
        .padding(.leading, RuleRow.indent)
    }

    @ViewBuilder private func line(_ side: RuleNoting.Side, _ text: String?) -> some View {
        if model.noting?.side == side, model.noting?.at == seam.at {
            RuleNoteField(model: model).padding(side == .above ? .bottom : .top, Self.room)
        } else if let text {
            RuleNoteText(text: RuleLayout.line(text) ?? "", whole: text, open: model.notable(side, at: seam.at) ? { model.note(side, at: seam.at) } : nil)
        } else if side == .above, seam.spaced, model.notable(.above, at: seam.at) {
            RuleNoteText(text: nil, whole: "", open: { model.note(.above, at: seam.at) })
        } else if side == .above, seam.spaced {
            Color.clear.frame(height: 14)
        }
    }
}

/// A comment in two lines at most, which a click opens for writing; where there is none, a word that says
/// so shows under the pointer.
private struct RuleNoteText: View {
    let text: String?
    let whole: String
    let open: (() -> Void)?
    @State private var hovering = false

    var body: some View {
        let words = Text(note: text ?? RuleText.ui("add_note"), size: 11)
            .lineLimit(2).truncationMode(.tail).fixedSize(horizontal: false, vertical: true)
        if let open {
            Button { withAnimation(.smooth(duration: 0.24)) { open() } } label: {
                words.foregroundStyle(text == nil ? Theme.t4 : Theme.t3)
                    .noteGround(hovering && text != nil, past: 0)
                    .opacity(text == nil && !hovering ? 0 : 1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain).pointerStyle(.horizontalText)
            .onHover { hovering = $0 }
            .animation(.easeOut(duration: 0.12), value: hovering)
            .help(whole).accessibilityLabel(text.map { RuleLayout.words($0).map(\.text).joined() } ?? RuleText.ui("add_note")).accessibilityHint(text == nil ? "" : RuleText.ui("edit_note"))
        } else {
            words.foregroundStyle(Theme.t3).frame(maxWidth: .infinity, alignment: .leading).help(whole)
        }
    }
}

extension Text {
    init(note: String, size: CGFloat) {
        self.init(note: note, font: .system(size: size), code: .system(size: size - 0.5, design: .monospaced))
    }
}

extension View {
    /// Behind the words and past them, which stay where they are. Over and under them only where
    /// the row has the room.
    fileprivate func noteGround(_ shows: Bool, past: CGFloat) -> some View {
        background {
            RoundedRectangle(cornerRadius: 5, style: .continuous).fill(Theme.fill).opacity(shows ? 1 : 0).padding(.horizontal, -6).padding(.vertical, -past)
        }
    }
}

/// The comment while it is written, in the place of its text.
private struct RuleNoteField: View {
    @Bindable var model: RulesModel
    @FocusState private var focused: Bool

    var body: some View {
        let note = model.noting
        HStack(alignment: .top, spacing: 12) {
            Group {
                // A list whose field still has the keys does not move its rows, only sets them down.
                if model.notingBusy { Text(note?.text ?? "").frame(maxWidth: .infinity, alignment: .leading) } else { field }
            }
            .font(.system(size: 11)).foregroundStyle(Theme.t2).lineLimit(1...12)
            .noteGround(true, past: RuleSeam.room)
            // Over a chosen row beside it, too.
            .background { Color(nsColor: .controlBackgroundColor).padding(.horizontal, -6).padding(.vertical, -RuleSeam.room) }
            HStack(spacing: 6) {
                if let error = note?.error { Text(error).font(.system(size: 11)).foregroundStyle(Theme.danger).lineLimit(1).help(error) }
                Button(L("不保存")) { model.discardNote() }
                Button(L("保存")) { model.saveNote() }.buttonStyle(.borderedProminent)
            }
            .controlSize(.small).disabled(model.notingBusy).fixedSize()
            // They take no height, so nothing moves when they come.
            .frame(height: 14)
        }
        .onChange(of: focused) { _, now in if now { begin() } else { model.leaveNote() } }
        // Written on once the question has gone.
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didEndSheetNotification)) { _ in if model.leaving == nil, model.noting != nil { focused = true } }
        .onChange(of: note?.error) { _, error in if error != nil { focused = true } }
    }
}

extension RuleNoteField {
    private var field: some View {
        TextField(L("注释"), text: Binding(get: { model.noting?.text ?? "" }, set: { if model.noting != nil { model.noting?.text = $0 } }),
                  prompt: Text(RuleText.ui("add_note")), axis: .vertical)
            .textFieldStyle(.plain)
            .focused($focused)
            .onSubmit { model.saveNote() }
            .onExitCommand { model.discardNote() }
            .onAppear { focused = true }
    }

    /// At the end of the text, which typing adds to: all of it is chosen when a field is entered.
    private func begin() {
        if let editor { editor.setSelectedRange(NSRange(location: (editor.string as NSString).length, length: 0)) }
        clear()
        // The field may take the keys, or be given its ground, only after it says so.
        DispatchQueue.main.async { clear() }
    }

    private var editor: NSTextView? { NSApp.keyWindow?.firstResponder as? NSTextView }

    /// The ground of the comment shows through the field.
    private func clear() { editor?.drawsBackground = false }
}
