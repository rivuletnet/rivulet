#if os(macOS)
import AppKit
#endif
import RivuletKit
import SwiftUI

/// The fields of a rule set: where it comes from, its format, and how a remote one updates.
package struct RuleSetForm: View {
    @Bindable var editor: RuleSetEditor

    private let formats = [
        ("binary", "sing-box · SRS"), ("source", "sing-box · JSON"),
        ("mihomo-yaml", "Mihomo · YAML"), ("mihomo-text", "Mihomo · Text"),
        ("mihomo-mrs", "Mihomo · MRS"), ("surge-domain", "Surge · 域名列表")
    ]
    private let behaviors = [("domain", "域名"), ("ipcidr", "IP 网段"), ("classical", "混合")]

    let summary: String?
    /// Whether it can be changed; else its fields are only shown.
    let writes: Bool

    package init(editor: RuleSetEditor, summary: String? = nil, writes: Bool = true) {
        self.summary = summary
        self.writes = writes
        self.editor = editor
    }

    package var body: some View {
        if writes { form } else { shown }
    }

    @ViewBuilder private var form: some View {
        #if os(iOS)
        fields.tint(.primary).multilineTextAlignment(.trailing).textInputAutocapitalization(.never).autocorrectionDisabled()
        #else
        fields
        #endif
    }

    @ViewBuilder private var shown: some View {
        let d = editor.draft
        Section {
            if d.remote {
                LabeledContent("地址") { SecretField(shown: d.url) }
            } else {
                LabeledContent("路径") { Text(d.path).textSelection(.enabled) }
            }
            LabeledContent("格式", value: formats.first { $0.0 == d.format }?.1 ?? d.format)
            if let kind = behaviors.first(where: { $0.0 == d.behavior }) { LabeledContent("条目类型", value: kind.1) }
        } header: { heading }
        if d.remote {
            Section {
                LabeledContent("更新间隔", value: d.interval.isEmpty ? "1d" : d.interval)
                LabeledContent("下载出口", value: d.detour.isEmpty ? "按规则" : Labels.outbound(d.detour))
            }
        }
    }

    @ViewBuilder private var heading: some View {
        #if os(iOS)
        if let summary { EditorHeading(summary) }
        #endif
    }

    @ViewBuilder private var fields: some View {
        if editor.name == nil { entry("名称", text: $editor.draft.name, prompt: "必填") }
        Section {
            Picker("来源", selection: $editor.draft.remote) {
                Text("远程地址").tag(true)
                Text("本地文件").tag(false)
            }.pickerStyle(.segmented)
            if editor.draft.remote {
                LabeledContent("地址") {
                    SecretField(Text("地址"), text: $editor.draft.url, prompt: Text("https://")).labelsHidden()
                }
            } else {
                LabeledContent("路径") {
                    TextField("路径", text: $editor.draft.path).labelsHidden()
                    #if os(macOS)
                    Button("选择…") {
                        let panel = NSOpenPanel()
                        if panel.runModal() == .OK, let url = panel.url { editor.draft.path = url.path }
                    }
                    #endif
                }
            }
            Picker("格式", selection: $editor.draft.format) {
                ForEach(formats, id: \.0) { pair in Text(pair.1).tag(pair.0) }
                if !formats.contains(where: { $0.0 == editor.draft.format }) {
                    Text(editor.draft.format).tag(editor.draft.format)
                }
            }
            if editor.draft.needsBehavior || editor.draft.format == "mihomo-mrs" {
                Picker("条目类型", selection: $editor.draft.behavior) {
                    Text(editor.draft.needsBehavior ? "请选择" : "自动").tag("")
                    ForEach(behaviors, id: \.0) { Text($0.1).tag($0.0) }
                }
            }
        } header: { heading }
        if editor.draft.remote {
            Section {
                entry("更新间隔", text: $editor.draft.interval, prompt: "1d")
                Picker("下载出口", selection: $editor.draft.detour) {
                    Text("按规则").tag("")
                    ForEach(editor.outbounds.filter { $0 != "block" }, id: \.self) { Text(Labels.outbound($0)).tag($0) }
                    if !editor.draft.detour.isEmpty && !editor.outbounds.contains(editor.draft.detour) {
                        Text(editor.draft.detour).tag(editor.draft.detour)
                    }
                }
            }
        }
    }

    /// A phone's form drops a field's own label.
    @ViewBuilder private func entry(_ label: String, text: Binding<String>, prompt: String) -> some View {
        #if os(iOS)
        LabeledContent(label) { TextField(label, text: text, prompt: Text(prompt)) }
        #else
        TextField(label, text: text, prompt: Text(prompt))
        #endif
    }
}
