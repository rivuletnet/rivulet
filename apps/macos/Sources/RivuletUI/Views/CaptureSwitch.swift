import AppKit
import RivuletControl
import SwiftUI

/// One of the menu bar popover's two independent capture buttons.
public struct CaptureSwitch: View {
    public enum Way: Sendable { case systemProxy, tun }

    let store: KernelStore
    let way: Way

    public init(store: KernelStore, way: Way) {
        self.store = store
        self.way = way
    }

    public var body: some View {
        if let look = store.captureLook {
            let proxy = way == .systemProxy
            let on = proxy ? look.systemProxy.on : look.tun.on
            let title = proxy ? TextTable.text(.word, "capture_way.system_proxy") : "TUN"
            Button {
                if proxy { store.setSystemProxy(!on) } else { store.setTun(!on) }
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: on ? "checkmark.circle.fill" : "circle")
                        .foregroundStyle(on ? Theme.accent : Theme.t4)
                    Text(title)
                }
                .font(.system(size: 12.5, weight: .medium))
                .foregroundStyle(on ? Theme.accentText : .secondary)
                .padding(.horizontal, 10)
                .frame(height: 26)
                .contentShape(Capsule())
            }
            .buttonStyle(.plain)
            .accessibilityValue(on ? L("已打开") : L("已关闭"))
            .accessibilityAddTraits(on ? .isSelected : [])
            .help(on ? L("关闭%@", title) : L("打开%@", title))
            .background(on ? Theme.accent.opacity(0.11) : Theme.fill, in: Capsule())
            .disabled(store.captureBusy)
        }
    }
}

/// The system proxy's options: the local proxy it points at and its port, and which
/// inbound it points at when there are several.
public struct SystemProxyOptions: View {
    let store: KernelStore

    public init(store: KernelStore) {
        self.store = store
    }

    public var body: some View {
        let settings = store.device?.settings ?? .null
        let port = DeviceShape.proxyPort(settings)
        let inbounds = store.summary.proxyInbounds
        let desired = store.capture?.desired
        let target = desired?.systemProxy == true ? desired?.inbound ?? inbounds.first : nil
        Form {
            Toggle(L("本机代理"), isOn: Binding(
                get: { port != nil },
                set: { on in store.finishPort(.proxy, enabled: on) }))
                // The system proxy points at it.
                .disabled(target != nil && target == DeviceShape.proxyName(settings))
            if let port {
                PortField(store: store, listener: .proxy, port: port)
            }
            if let target, inbounds.count > 1 {
                Picker(L("监听"), selection: Binding(get: { target }, set: { store.setSystemProxyInbound($0) })) {
                    ForEach(inbounds, id: \.self) { Text($0).tag($0) }
                }
            }
        }
        .formStyle(.grouped)
        .portForm(store: store, listener: .proxy)
        .scrollDisabled(true)
        .frame(width: 280)
        .fixedSize(horizontal: false, vertical: true)
        .disabled(store.deviceBusy || store.captureBusy)
    }
}

/// The tag and 恢复 under the popover's switches, while the system disagrees.
struct CaptureMismatchRow: View {
    let store: KernelStore

    var body: some View {
        if let look = store.captureLook, !look.matches {
            HStack {
                Image(systemName: "exclamationmark.circle").foregroundStyle(Theme.temporary)
                Text(look.tag ?? L("不一致")).lineLimit(1).help(look.help ?? "")
                Spacer()
                Button(TextTable.text(.button, "restore_capture")) { store.restoreCapture() }
                    .controlSize(.small)
                    .disabled(store.captureBusy)
            }
            .font(.callout)
        }
    }
}

/// Green when desired and actual agree, yellow when not; a spinner while switching.
struct CaptureDot: View {
    let look: CaptureLook
    var busy = false

    var body: some View {
        Group {
            if busy {
                ProgressView().controlSize(.mini)
            } else {
                Dot(color: look.matches ? Theme.ok : Theme.temporary)
            }
        }
        .frame(width: 12, height: 12)
        .help([look.matches ? L("一致") : look.tag, look.help].compactMap { $0 }.joined(separator: "\n"))
        .accessibilityLabel(look.matches ? L("一致") : look.tag ?? L("不一致"))
    }
}

/// The status item menu's section: the two switches as check items and, when the system
/// disagrees, the tag with 恢复.
@MainActor
enum CaptureMenu {
    static func add(to menu: NSMenu, store: KernelStore) {
        guard let look = store.captureLook else { return }
        menu.addItem(.sectionHeader(title: L("接管")))
        let proxy = ClosureMenuItem(TextTable.text(.word, "capture_way.system_proxy")) { store.setSystemProxy(!look.systemProxy.on) }
        proxy.state = look.systemProxy.on ? .on : .off
        let tun = ClosureMenuItem("TUN") { store.setTun(!look.tun.on) }
        tun.state = look.tun.on ? .on : .off
        for item in [proxy, tun] {
            item.isEnabled = !store.captureBusy
            menu.addItem(item)
        }
        if !look.matches {
            let item = ClosureMenuItem(L("恢复（%@）", look.tag ?? L("不一致"))) { store.restoreCapture() }
            item.image = NSImage(systemSymbolName: "exclamationmark.circle", accessibilityDescription: nil)
            item.toolTip = look.help
            item.isEnabled = !store.captureBusy
            menu.addItem(item)
        }
    }
}
