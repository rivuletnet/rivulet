import RivuletControl
import SwiftUI

/// The sidebar and the settings form share one review and one write path.
public struct EndpointRemovalSheet: View {
    let removal: EndpointRemoval
    @State private var attempt = 0
    @Environment(\.dismiss) private var dismiss

    public init(removal: EndpointRemoval) {
        self.removal = removal
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 14) {
                Image(systemName: "trash")
                    .font(.system(size: 21, weight: .medium))
                    .foregroundStyle(Theme.danger)
                    .frame(width: 42, height: 42)
                    .background(Theme.danger.opacity(0.10), in: Circle())
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 4) {
                    Text(TextTable.text(.message, "endpoint_remove", ["type": EndpointKind.title(removal.type), "endpoint": removal.name]))
                        .font(.headline).lineLimit(2).truncationMode(.middle)
                        .help(removal.name)
                    Text(removal.type == EndpointKind.tailscale ? L("保留本机的 Tailscale 登录身份") : L("保留本机的 WireGuard 密钥"))
                        .foregroundStyle(.secondary)
                }
            }
            Group {
                if let error = removal.error {
                    ViewThatFits(in: .vertical) {
                        Text(error).fixedSize(horizontal: false, vertical: true)
                        ScrollView { Text(error).frame(maxWidth: .infinity, alignment: .leading) }
                    }
                    .frame(maxHeight: 126, alignment: .topLeading)
                    .textSelection(.enabled)
                } else if let count = removal.affectedFlows {
                    Text(count == 0 ? L("当前没有连接使用此端点。") : L("当前有 %@ 条相关连接。删除后保留已建立的连接。", count))
                } else {
                    HStack {
                        ProgressView().controlSize(.small)
                        Text(L("正在检查引用和连接…"))
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: 10) {
                Spacer()
                if removal.saving { ProgressView().controlSize(.small) }
                Button(L("取消")) { dismiss() }.keyboardShortcut(.cancelAction)
                if removal.error != nil {
                    Button(L("重新检查")) { attempt += 1 }
                } else {
                    Button(L("删除"), role: .destructive) {
                        Task { if await removal.remove() { dismiss() } }
                    }
                    .disabled(removal.affectedFlows == nil)
                }
            }
            .disabled(removal.saving)
        }
        .padding(22)
        .frame(width: 392)
        .interactiveDismissDisabled(removal.saving)
        .task(id: attempt) { await removal.prepare() }
    }
}
