import RivuletKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif
import SwiftUI

/// The ✕ that closes a side panel; Esc does the same.
public struct CloseButton: View {
    let action: () -> Void

    public init(action: @escaping () -> Void) {
        self.action = action
    }

    public var body: some View {
        Button(action: action) {
            Image(systemName: "xmark.circle.fill").font(.system(size: 16)).foregroundStyle(.tertiary)
        }
        .buttonStyle(.plain)
        .keyboardShortcut(.cancelAction)
        .help(L("关闭（Esc）"))
    }
}

/// Puts lines on the pasteboard, one per line.
@MainActor public func copy(_ lines: [String]) {
    #if os(macOS)
    NSPasteboard.general.clearContents()
    NSPasteboard.general.setString(lines.joined(separator: "\n"), forType: .string)
    #else
    UIPasteboard.general.string = lines.joined(separator: "\n")
    #endif
}
