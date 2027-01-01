import RivuletControl
import RivuletKit
import SwiftUI

/// The local proxy: a mixed inbound on loopback, off until turned on. The phone's; the
/// Mac has it in the toolbar's capture menu. Its switch is the first row and the port
/// shows while it is on. Changes go to `device.set`.
public struct LocalProxySections: View {
    let store: KernelStore

    public init(store: KernelStore) { self.store = store }

    public var body: some View {
        if let settings = store.device?.settings {
            ProxySection(store: store, settings: settings)
            if let e = store.deviceError {
                Section {
                    Label(e, systemImage: "exclamationmark.triangle").foregroundStyle(Theme.danger)
                }
            }
        } else {
            Section {
                LabeledContent(L("本机设置"), value: store.status.isOpen || store.reaching ? L("读取中") : L("没有连上"))
            }
        }
    }
}

private struct ProxySection: View {
    let store: KernelStore
    let settings: JSONValue

    var body: some View {
        let port = DeviceShape.proxyPort(settings)
        Section {
            Toggle(L("本机代理"), isOn: Binding(
                get: { port != nil },
                set: { on in store.finishPort(.proxy, enabled: on) }))
            if let port {
                PortField(store: store, listener: .proxy, port: port)
            }
        }
        .disabled(store.deviceBusy)
        .animation(.easeOut(duration: 0.2), value: port != nil)
    }
}

/// One device snapshot backs the remote panel's inline controls and its accounts.
/// Changing scope or port preserves the accounts, TLS and any unexposed keys.
@MainActor public struct PanelBindings {
    private let store: KernelStore
    private let settings: JSONValue
    private let generation: UInt64?
    public let panel: (listen: String, port: Int)?

    public init(store: KernelStore, settings: JSONValue) {
        self.store = store
        self.settings = settings
        generation = store.device?.generation
        panel = DeviceShape.panel(settings)
    }

    public var enabled: Binding<Bool> {
        Binding(get: { panel != nil }, set: { on in
            guard current else { return }
            store.finishPort(.panel, enabled: on)
        })
    }

    public var localNetwork: Binding<Bool> {
        Binding(get: { panel.map { !["127.0.0.1", "::1", "localhost"].contains($0.listen) } ?? false }, set: { wide in
            guard current, panel != nil else { return }
            store.finishPort(.panel, listen: wide ? DeviceShape.anyAddress : DeviceShape.loopback)
        })
    }

    private var current: Bool {
        guard let device = store.device else { return false }
        return !store.deviceBusy && device.generation == generation && device.settings == settings
    }

    /// Preparing a password can outlive the account list that started the operation.
    public func replaceAccounts(_ accounts: [JSONValue]) -> Bool {
        guard current, store.status.isOpen else { return false }
        store.setDevice(DeviceShape.accounts(accounts, in: settings))
        return true
    }
}

/// A text field can keep focus when the user taps empty space in a form.
private struct PortBounds: PreferenceKey {
    static let defaultValue = CGRect.null
    static func reduce(value: inout CGRect, nextValue: () -> CGRect) { value = value.union(nextValue()) }
}

extension View {
    public func portForm(store: KernelStore, listener: KernelStore.Listener) -> some View {
        modifier(PortForm(store: store, listener: listener))
    }
}

private struct PortForm: ViewModifier {
    let store: KernelStore
    let listener: KernelStore.Listener
    @State private var field = CGRect.null

    func body(content: Content) -> some View {
        content
            .onPreferenceChange(PortBounds.self) { field = $0 }
            .simultaneousGesture(SpatialTapGesture(coordinateSpace: .global).onEnded { tap in
                if !field.contains(tap.location) { store.leavePort(listener) }
            })
    }
}

extension KernelStore {
    /// The switch can take focus on press and toggle on release. Give it first use of
    /// the draft. This task belongs to the store even if the field goes away.
    fileprivate func leavePort(_ listener: Listener) {
        guard let text = portDraft[listener] else { return }
        Task {
            #if os(macOS)
            while NSEvent.pressedMouseButtons != 0 { try? await Task.sleep(for: .milliseconds(16)) }
            #endif
            await Task.yield()
            if portDraft[listener] == text { finishPort(listener) }
        }
    }
}

public struct PortField: View {
    let store: KernelStore
    let listener: KernelStore.Listener
    let port: Int
    @FocusState private var focused: Bool

    public init(store: KernelStore, listener: KernelStore.Listener, port: Int) {
        self.store = store
        self.listener = listener
        self.port = port
    }

    public var body: some View {
        let text = Binding(get: { store.portDraft[listener] ?? String(port) }, set: { store.portDraft[listener] = $0 })
        FieldRow(label: Text(L("端口"))) {
            TextField(L("端口"), text: text, prompt: Text(String(port)))
                .monospacedDigit()
                .focused($focused)
                .background {
                    GeometryReader { view in
                        Color.clear.preference(key: PortBounds.self, value: view.frame(in: .global))
                    }
                }
                #if os(iOS)
                .keyboardType(.numberPad)
                .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillHideNotification)) { _ in
                    store.leavePort(listener)
                }
                #else
                .onReceive(NotificationCenter.default.publisher(for: NSWindow.didResignKeyNotification)) { _ in
                    if focused { store.leavePort(listener) }
                }
                .onReceive(NotificationCenter.default.publisher(for: NSWindow.willCloseNotification)) { _ in
                    if focused { store.finishPort(listener) }
                }
                #endif
                .onSubmit { store.finishPort(listener) }
                .onChange(of: focused) { if !focused { store.leavePort(listener) } }
                .onDisappear { store.finishPort(listener) }
        }
    }
}
