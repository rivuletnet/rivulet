import RivuletControl
import SwiftUI

extension MainWindowView {
    /// Endpoint pages put the kind below the endpoint's name. Elsewhere the subtitle
    /// describes the device, with service and upgrade messages taking priority.
    var pageSubtitle: String {
        if model.shownEndpoint != nil { return model.page.title }
        let store = model.store
        let state = RunState.of(store)
        if let note = KernelControl.upgradeNote(store) ?? KernelControl.unavailableReason(store) {
            return state.subtitle(note: note)
        }
        guard state == .running, let capture = store.captureLook else { return state.subtitle() }
        return capture.status(busy: store.captureBusy)
    }
}

extension WindowModel {
    package var toolbarControl: KernelControl {
        let value = KernelControl.of(store, RunState.of(store))
        if value == .start, page == .overview, setupGuide != nil { return .hidden }
        return value
    }
}

private extension CaptureLook {
    func status(busy: Bool) -> String {
        if busy { return L("正在切换接管方式…") }
        guard matches else { return L("接管状态不一致") }
        if !systemProxy.on && !tun.on { return L("未接管系统流量") }
        return Self.label(systemProxy: systemProxy.on, tun: tun.on) + (tun.on ? L(" 接管中") : L("接管中"))
    }
}

struct DeviceToolbar: ToolbarContent {
    let model: WindowModel

    var body: some ToolbarContent {
        let store = model.store
        let state = RunState.of(store)
        let control = model.toolbarControl
        let modes = store.modes
        let showMode = state == .running && store.runtime != nil && modes.count > 1
        let capture = store.captureLook

        ToolbarItem(placement: .primaryAction) {
            NoticePill(model: model)
        }
        .sharedBackgroundVisibility(.hidden)
        if showMode || capture != nil {
            ToolbarSpacer(.fixed, placement: .primaryAction)
            ToolbarItem(placement: .primaryAction) {
                HStack(spacing: 16) {
                    if showMode { ModeMenu(store: store, modes: modes) }
                    if let capture { CaptureOptionsMenu(store: store, look: capture) }
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.visible)
                .font(.system(size: 13, weight: .regular))
                .fixedSize()
                .padding(.horizontal, 4)
                .disabled(state != .running || store.service?.busy == true || control == .updating)
            }
            .sharedBackgroundVisibility(.hidden)
        }
        if control != .hidden {
            ToolbarSpacer(.fixed, placement: .primaryAction)
            ToolbarItem(placement: .primaryAction) {
                KernelButton(control: control) {
                    if control == .start, model.setupGuide != nil { model.page = .overview }
                    else { control.perform(store) }
                }
            }
        }
    }
}

private struct ModeMenu: View {
    let store: KernelStore
    let modes: [String]

    var body: some View {
        let selection = Binding(get: { store.runtime?.mode ?? "rule" }, set: store.setMode)
        let title = Labels.mode(selection.wrappedValue)
        Menu {
            Picker(L("模式"), selection: selection) {
                ForEach(modes, id: \.self) { Text(Labels.mode($0)).tag($0) }
            }
            .pickerStyle(.inline)
        } label: {
            Text(title).lineLimit(1).truncationMode(.middle)
        }
        // The native pop-up measures its own title, ignoring the label's frame.
        // Constrain the control so a long mode cannot evict the capture and stop buttons.
        .frame(maxWidth: 124)
        .help(L("路由模式，%@", title))
        .accessibilityLabel(L("路由模式，%@", title))
    }
}

private struct CaptureOptionsMenu: View {
    let store: KernelStore
    let look: CaptureLook
    @State private var showingOptions = false

    var body: some View {
        let status = look.status(busy: store.captureBusy)
        Menu {
            Toggle(TextTable.text(.word, "capture_way.system_proxy"), isOn: Binding(
                get: { look.systemProxy.on }, set: store.setSystemProxy))
            Toggle("TUN", isOn: Binding(get: { look.tun.on }, set: store.setTun))
            Divider()
            Button(L("系统代理选项…")) { showingOptions = true }
            if !look.matches {
                let restore = TextTable.text(.button, "restore_capture")
                Button(L("%@（%@）", restore, look.tag ?? L("不一致")), systemImage: "exclamationmark.circle") {
                    store.restoreCapture()
                }
                .help(look.help ?? status)
            }
        } label: {
            Text(L("接管"))
        }
        .help([status, look.tag, look.help].compactMap { $0 }.joined(separator: "\n"))
        .accessibilityLabel(L("接管方式，%@", status))
        .disabled(store.captureBusy || store.deviceBusy)
        .popover(isPresented: $showingOptions, arrowEdge: .bottom) {
            SystemProxyOptions(store: store)
        }
    }
}
