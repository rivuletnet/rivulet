import RivuletControl
import RivuletKit
import SwiftUI

/// Both editors keep a fixed toolbar footprint through preflight and persistence.
package struct EditorSave: View {
    let title: String
    let writable: Bool
    /// Whether it can be applied for a while: the configuration is in use.
    let offersTemporary: Bool
    let enabled: Bool
    let busy: Bool
    let submit: (RuleEditing.Mode, RerouteDraft.Duration?) -> Void

    package init(
        title: String, writable: Bool, temporary: Bool = true, enabled: Bool, busy: Bool,
        submit: @escaping (RuleEditing.Mode, RerouteDraft.Duration?) -> Void
    ) {
        self.title = title
        self.writable = writable
        offersTemporary = temporary
        self.enabled = enabled
        self.busy = busy
        self.submit = submit
    }

    package var body: some View {
        if !offersTemporary {
            Button { submit(.write, nil) } label: { label }
                .keyboardShortcut("s", modifiers: .command)
                .buttonStyle(.glassProminent)
                .disabled(!enabled)
        } else if writable {
            Menu {
                temporary
            } label: {
                label
            } primaryAction: { submit(.write, nil) }
            .keyboardShortcut("s", modifiers: .command)
            .buttonStyle(.glassProminent)
            .disabled(!enabled)
            .help(L("写进配置文件，或从菜单临时应用"))
        } else {
            Menu(L("临时应用")) { temporary }.disabled(!enabled)
        }
    }

    private var label: some View {
        Text(title).fontWeight(.medium).frame(minWidth: 46)
            .opacity(busy ? 0 : 1)
            .overlay { if busy { ProgressView().controlSize(.small) } }
    }

    private var temporary: some View {
        ForEach(RerouteDraft.Duration.temporary, id: \.self) { duration in
            Button(L("临时应用 %@", duration.label)) { submit(.temporary, duration) }
        }
    }
}

extension View {
    package func confirmLargePreview(_ mode: Binding<RuleEditing.Mode?>, perform: @escaping (RuleEditing.Mode) -> Void) -> some View {
        confirmationDialog(
            L("无法预览对现有连接的影响"), isPresented: Binding(
                get: { mode.wrappedValue != nil }, set: { if !$0 { mode.wrappedValue = nil } }
            ), titleVisibility: .visible, presenting: mode.wrappedValue
        ) { request in
            Button(action: { perform(request) }) { Text(request == .write ? L("校验并保存") : L("校验并临时应用")) }
            Button(L("取消"), role: .cancel) {}
        } message: { _ in
            Text(L("预演结果超出大小限制。保存时仍会校验，通过后才会应用。"))
        }
    }
}
