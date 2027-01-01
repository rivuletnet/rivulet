import AppKit
import SwiftUI

/// For checking the home page's toolbar button on a real Mac: `-showToolbarDemo YES` opens
/// one small window per state, each with that state's button in a real toolbar, side by
/// side. The glass toolbar does not render in the offscreen screenshots.
@MainActor
public enum ToolbarDemo {
    static var windows: [NSWindow] = []

    public static func show() {
        let states: [(KernelControl, String, String)] = [
            (.start, L("已停止"), L("启动：醒目的玻璃按钮")),
            (.stop, L("运行中 · 规则模式"), L("停止：普通的玻璃按钮")),
            (.starting, L("正在启动…"), L("启动中：转圈，不能点")),
            (.updating, L("运行中 · 正在更新…"), L("更新中：转圈，不能点")),
            (.approval, L("正在启动…"), L("等待批准：打开系统设置")),
            (.hidden, L("运行中 · 由命令行装的服务运行"), L("不能控制：没有按钮，副标题说原因")),
        ]
        let screen = NSScreen.main?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        for (i, (control, subtitle, note)) in states.enumerated() {
            let view = NavigationStack {
                Text(note)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .navigationTitle(L("首页"))
                    .navigationSubtitle(subtitle)
                    .toolbar {
                        if control != .hidden {
                            ToolbarItem(placement: .primaryAction) {
                                KernelButton(control: control) {}
                            }
                        }
                    }
            }
            let host = NSHostingController(rootView: view)
            host.sceneBridgingOptions = [.toolbars, .title]
            let window = NSWindow(
                contentRect: NSRect(x: 0, y: 0, width: 520, height: 160),
                styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView], backing: .buffered,
                defer: false)
            window.isReleasedWhenClosed = false
            window.toolbarStyle = .unified
            window.contentViewController = host
            window.setContentSize(NSSize(width: 520, height: 160))
            window.setFrameOrigin(NSPoint(x: screen.minX + 40, y: screen.maxY - 40 - CGFloat(i + 1) * 190))
            window.makeKeyAndOrderFront(nil)
            windows.append(window)
        }
        NSApp.setActivationPolicy(.regular)
        NSApp.activate()
    }
}
