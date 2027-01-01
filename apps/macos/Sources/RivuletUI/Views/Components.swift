import AppKit
import RivuletControl
import SwiftUI
struct Tag: View {
    let text: String
    var body: some View {
        Text(text).font(.system(size: 11)).foregroundStyle(Theme.t2)
            .padding(.horizontal, 7).frame(height: 19)
            .background(RoundedRectangle(cornerRadius: 6).fill(Theme.fill))
    }
}

/// Connection status in words, for headers and banners.
@MainActor enum StatusText {
    static func line(_ store: KernelStore) -> String {
        switch store.status {
        case .open:
            return TextTable.text(.word, "tailscale_state.running")
        case .connecting: return L("连接中…")
        case .retrying(let reason): return store.stoppedOnPurpose ? L("已停止") : reason
        case .stopped: return TextTable.text(.word, "io_kind.not connected")
        }
    }

    static func color(_ s: ConnectionStatus) -> Color {
        switch s {
        case .open: Theme.ok
        case .connecting: Theme.temporary
        case .retrying, .stopped: Theme.danger
        }
    }
}
