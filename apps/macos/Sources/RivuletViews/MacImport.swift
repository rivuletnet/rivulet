#if os(macOS)
import AppKit
import RivuletControl
import RivuletKit
import SwiftUI

/// The same entry point for first use and later imports. Read the pasteboard
/// only in the Paste action. Never show a downloaded URL on the review step.
public struct MacImportSource: View {
    @Binding var text: String
    let busy: Bool
    let next: String
    /// Why what is in the box could not be read, shown under it: gone once that is changed,
    /// which is for whoever holds both.
    let error: String?
    /// What was given is sealed: its passphrase is asked for in the place of the text.
    let sealed: SealedAsk?
    let open: () -> Void
    let preview: () -> Void
    let clear: () -> Void
    @FocusState private var writing: Bool
    @State private var issue: String?

    public init(
        text: Binding<String>, busy: Bool, next: String = L("预览"), error: String? = nil, sealed: SealedAsk? = nil, open: @escaping () -> Void,
        preview: @escaping () -> Void, clear: @escaping () -> Void = {}
    ) {
        _text = text
        self.busy = busy
        self.next = next
        self.error = error
        self.sealed = sealed
        self.open = open
        self.preview = preview
        self.clear = clear
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let sealed {
                PassphraseField(Bindable(sealed).passphrase, open: preview, clear: clear).frame(height: 86, alignment: .top).padding(13)
            } else {
                ZStack(alignment: .topLeading) {
                    TextEditor(text: $text)
                        .focused($writing)
                        .font(.body.monospaced())
                        .autocorrectionDisabled()
                        .scrollContentBackground(.hidden)
                        .accessibilityLabel(L("订阅地址、节点链接或配置文本"))
                        .frame(height: 86)
                    if text.isEmpty {
                        Text(L("订阅地址、节点链接或配置文本")).foregroundStyle(.tertiary)
                            .padding(.leading, 5).allowsHitTesting(false)
                    }
                }.padding(13)
            }
            if let shown = issue ?? sealed?.error ?? error {
                ErrorLine(text: shown).padding(.horizontal, 16).padding(.bottom, 12)
            }
            Divider().padding(.horizontal, 14)
            HStack(spacing: 16) {
                Button {
                    guard let value = NSPasteboard.general.string(forType: .string), !value.isEmpty else {
                        issue = L("剪贴板没有可用文本")
                        return
                    }
                    text = value
                    writing = true
                } label: { Label(L("粘贴"), systemImage: "doc.on.clipboard") }
                Button { issue = nil; open() } label: { Label(L("选择文件…"), systemImage: "folder") }
                Spacer()
                if busy { ProgressView().controlSize(.small) }
                if !text.isEmpty, sealed == nil {
                    Button { text = ""; writing = true } label: {
                        Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary)
                    }.help(L("清空")).accessibilityLabel(L("清空"))
                }
                Button(next) { issue = nil; preview() }
                    .keyboardShortcut(.return, modifiers: .command)
                    .buttonStyle(.borderedProminent)
                    .disabled(sealed.map { !$0.ready } ?? text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
            .buttonStyle(.borderless).padding(.horizontal, 16).padding(.vertical, 12)
        }
        .disabled(busy)
        .background(Color(nsColor: .textBackgroundColor), in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(writing ? Color.accentColor.opacity(0.65) : Theme.line, lineWidth: 1))
        .onChange(of: text) { issue = nil }
    }
}

struct MacImport: View {
    @Bindable var model: ImportModel
    var sharing = Sharing()
    let close: () -> Void

    private var nodesOnly: Bool { if case .nodes? = model.preview { true } else { false } }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                Image(systemName: model.preview == nil ? "square.and.arrow.down" : "doc.text.magnifyingglass")
                    .font(.system(size: 22, weight: .medium)).foregroundStyle(Color.accentColor)
                VStack(alignment: .leading, spacing: 3) {
                    Text(model.heading)
                        .font(.title3.weight(.semibold)).lineLimit(1).truncationMode(.middle)
                }
                Spacer()
                if model.preview != nil {
                    Button(L("重新选择")) { model.back() }.buttonStyle(.link)
                }
            }.padding(.horizontal, 24).padding(.vertical, 20)
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    switch model.preview {
                    case .config(let preview, let counts, _):
                        VStack(alignment: .leading, spacing: 10) {
                            if let title = model.title { Text(title).font(.headline).lineLimit(1).truncationMode(.middle) }
                            ConfigPreviewView(preview: preview, counts: counts)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(16).background(.background, in: RoundedRectangle(cornerRadius: 14))
                    case .nodes(let source, let count, let skipped):
                        VStack(alignment: .leading, spacing: 14) {
                            Label(RivuletLanguage.current.count(.nodes, count), object: .node).font(.headline)
                            if case .source(let name, _) = source {
                                Label(L("以后跟着「%@」更新", name), systemImage: "arrow.clockwise").foregroundStyle(.secondary)
                            }
                            if !model.there {
                                Divider()
                                Picker(model.into == nil ? L("加入组并设为默认出口") : L("加入组"), selection: $model.group) {
                                    ForEach(model.groupChoices, id: \.self) { Text($0).tag($0) }
                                }
                            }
                            if !skipped.isEmpty {
                                RowDisclosure(L("跳过 %@ 项", skipped.count)) { SkippedList(lines: skipped) }
                            }
                        }.padding(16).background(.background, in: RoundedRectangle(cornerRadius: 14))
                    case nil:
                        MacImportSource(
                            text: $model.input, busy: model.busy, error: model.error, sealed: model.sealed, open: open, preview: model.previewInput,
                            clear: model.giveUpSealed)
                            .receivesNearby(sharing, on: model.into == nil)
                    }
                    ExpiredLine(model: model)
                    if model.preview != nil, let error = model.error { ErrorLine(text: error).textSelection(.enabled) }
                }.padding(.horizontal, 24).padding(.bottom, 14).frame(maxWidth: .infinity, alignment: .leading)
            }
            Divider()
            HStack {
                if model.busy { ProgressView().controlSize(.small) }
                if model.preview == nil, model.into == nil { NearbyLine(sharing) }
                Spacer()
                Button(L("取消"), action: close).keyboardShortcut(.cancelAction)
                if model.preview != nil {
                    Button(nodesOnly ? L("添加节点") : L("导入")) { model.apply() }
                    .buttonStyle(.borderedProminent)
                    .disabled(nodesOnly && model.group.isEmpty)
                }
            }.padding(.horizontal, 22).padding(.vertical, 14)
        }
        .frame(width: 570, height: nodesOnly ? 428 : model.preview != nil ? 300 : model.error ?? model.sealed?.error == nil ? 290 : 326)
        .disabled(model.busy && model.preview != nil)
        .interactiveDismissDisabled(model.busy && model.preview != nil)
        .takeoverConfirmation(store: model.store, sheet: true)
        .onChange(of: model.done) { _, done in if done { close() } }
    }

    private func open() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = ImportInput.types
        panel.allowsOtherFileTypes = true
        if panel.runModal() == .OK, let url = panel.url { model.previewFile(url) }
    }
}
#endif
