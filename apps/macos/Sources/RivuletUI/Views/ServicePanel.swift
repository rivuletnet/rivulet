import RivuletControl
import SwiftUI

/// Running a kernel and owning the installation are separate states.
struct KernelSettings: View {
    let store: KernelStore
    let compact: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 6) {
                Text(L("内核")).fixedSize()
                Dot(color: store.status.isOpen && !store.standby ? Theme.ok : Theme.t4)
                Text(store.status.isOpen ? (store.standby ? L("待机") : TextTable.text(.word, "tailscale_state.running")) : store.reaching ? L("读取中") : L("没有连上"))
                    .foregroundStyle(Theme.t3).font(.system(size: 12)).fixedSize()
                Spacer(minLength: 0)
                Text(store.kernelBuild ?? "—").monospacedDigit().foregroundStyle(Theme.t3)
                    .lineLimit(1).truncationMode(.middle).textSelection(.enabled).help(store.kernelBuild ?? "—")
                    .accessibilityLabel(L("内核版本 %@", store.kernelBuild ?? "—"))
            }
            .frame(height: compact ? 34 : 39)
            if let service = store.service, service.kernelUpdate != nil, let bundled = service.env.bundledBuild {
                if service.failure?.needsRestart == true {
                    RestartKernelButton(service: service, store: store)
                } else {
                    Button(L("更新到 %@", bundled)) { service.updateKernel(config: store.configPath) }
                        .disabled(service.busy).lineLimit(1).truncationMode(.middle).help(L("更新内核 · %@", bundled))
                        .padding(.bottom, 6)
                }
            }
            if let previous = store.info?.previous {
                LabeledContent(L("旧内核"), value: L("进程 %@ · TUN 连接 %@", previous.pid, previous.tunFlows))
                    .font(.callout).padding(.bottom, 8)
                    // The kernel does not say when the old one is done.
                    .task(id: previous.pid) { await store.followPrevious() }
            }
            Divider()
            if let service = store.service {
                ServiceRows(service: service, store: store)
                if let command = service.command {
                    Divider()
                    CommandRow(command: command)
                }
            } else {
                LabeledContent(L("系统服务"), value: L("不可用")).frame(height: 38)
            }
        }
        .padding(.horizontal, 16).padding(.bottom, 4)
    }
}

private struct ServiceRows: View {
    let service: ServiceController
    let store: KernelStore
    @State private var removing = false
    @State private var closing = false

    var body: some View {
        HStack(spacing: 7) {
            Text(L("系统服务"))
            Spacer(minLength: 2)
            if service.busy { ProgressView().controlSize(.mini) }
            Text(title).foregroundStyle(Theme.t3)
            switch service.state {
            case .off:
                Button(L("打开")) { service.start() }.disabled(service.busy)
                manage
            case .on:
                manage
            case .awaitingApproval:
                Button(L("打开系统设置")) { service.registry.openApprovalSettings() }
            case .commandLine:
                Button(L("改由 App 管理…")) { service.takeOver() }
                    .disabled(service.busy).help(L("rivulet service uninstall，再注册"))
            case .unavailable: EmptyView()
            }
        }
        .frame(minHeight: 38).help(about)
        .onAppear { service.refresh() }
        if service.note != nil {
            HStack {
                ServiceNote(service: service, color: Theme.reject)
                if service.failure?.needsRestart == true && service.kernelUpdate == nil {
                    Spacer()
                    RestartKernelButton(service: service, store: store)
                }
            }
        }
    }

    private var manage: some View {
        Menu {
            if service.adminMode, service.state == .on {
                Text(L("安装方式 · 管理员密码"))
                Divider()
            }
            if !service.adminMode, service.state == .on {
                Button(L("关闭服务…")) { closing = true }
            }
            Button(L("卸载 Rivulet…"), role: .destructive) { removing = true }
        } label: {
            Image(systemName: "ellipsis.circle").font(.system(size: 15))
                .frame(width: 24, height: 24).contentShape(Rectangle())
        }
        .menuStyle(.button).menuIndicator(.hidden).buttonStyle(OverviewButtonStyle(horizontalInset: 0))
        .disabled(service.busy).help(L("管理系统服务")).accessibilityLabel(L("管理系统服务"))
        .confirmationDialog(L("关闭系统服务？"), isPresented: $closing, titleVisibility: .visible) {
            Button(L("关闭服务"), role: .destructive) { service.stop() }
            Button(L("取消"), role: .cancel) {}
        } message: {
            Text(L("当前代理连接会断开，配置文件会保留。"))
        }
        .confirmationDialog(L("要卸载 Rivulet 吗？"), isPresented: $removing, titleVisibility: .visible) {
            Button(L("卸载，保留配置和记录"), role: .destructive) { uninstall(deleting: false) }
            Button(L("卸载，一起删除"), role: .destructive) { uninstall(deleting: true) }
            Button(L("取消"), role: .cancel) {}
        } message: {
            Text(L("配置和记录包括节点、规则、设置和流量记录。"))
        }
    }

    private func uninstall(deleting records: Bool) {
        Task { if await service.uninstall(deleting: records) { await service.leave?(records) } }
    }

    /// What the service is and what the switch does.
    private var about: String {
        var s = L("以 root 运行 rivulet supervise，开机自动启动，当前登录的用户可以控制。")
        if service.adminMode {
            s += L("停止时内核待机，撤销它对网络的改动。")
        } else {
            s += L("关闭时内核退出，撤销它对网络的改动。")
        }
        if service.state == .unavailable { s += "\n\n\(service.unavailableReason)" }
        return s
    }

    private var title: String {
        switch service.state {
        case .unavailable: L("不可用")
        case .commandLine: L("命令行服务")
        case .off: L("未安装")
        case .awaitingApproval: TextTable.text(.word, "tailscale_state.needs_approval")
        case .on: L("已安装")
        }
    }
}

/// Whether terminals, and the agents that work in them, can run `rivulet`.
struct CommandRow: View {
    let command: CommandLink
    @State private var intro = false
    /// The way the switch goes once the password's purpose is read.
    @State private var turning: Bool?

    var body: some View {
        HStack(spacing: 7) {
            Text(L("命令行")).fixedSize()
            Text(["claude-code", "codex"].map { TextTable.text(.word, "agent.\($0)") }.joined(separator: " · "))
                .font(.system(size: 12)).foregroundStyle(Theme.t3).fixedSize()
            Button { intro.toggle() } label: {
                Image(systemName: "info.circle").foregroundStyle(Theme.t3).contentShape(Rectangle())
            }
            .buttonStyle(.plain).help(L("说明")).accessibilityLabel(L("命令行的说明"))
            .popover(isPresented: $intro, arrowEdge: .bottom) { CommandIntro() }
            Spacer(minLength: 2)
            if let failure = command.failure {
                Text(failure).font(.system(size: 12)).foregroundStyle(Theme.reject).lineLimit(1).help(failure)
            } else if let other = command.other {
                let path = (other as NSString).abbreviatingWithTildeInPath
                Text(path).font(.system(size: 12, design: .monospaced)).foregroundStyle(Theme.t3)
                    .lineLimit(1).truncationMode(.middle).textSelection(.enabled).help(L("已有 %@", path))
            }
            Toggle(L("命令行"), isOn: Binding(get: { command.state == .on }, set: { on in
                if command.purpose(on) != nil { turning = on } else { Task { await command.set(on) } }
            }))
                .toggleStyle(.switch).controlSize(.small).labelsHidden().disabled(command.state == .taken || command.busy)
                .confirmationDialog(turning == false ? L("关闭命令行？") : L("打开命令行？"),
                                    isPresented: Binding(get: { turning != nil }, set: { if !$0 { turning = nil } }),
                                    titleVisibility: .visible, presenting: turning) { on in
                    Button(on ? L("打开…") : L("关闭…")) { Task { await command.set(on) } }
                    Button(L("取消"), role: .cancel) {}
                } message: { on in
                    if let purpose = command.purpose(on) { Text(L("管理员密码用来%@。", purpose)) }
                }
        }
        .frame(minHeight: 38)
        .onAppear { command.refresh() }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in command.refresh() }
    }
}

/// The last failed service command in a few words, the kernel's own in the tooltip; else
/// the service's message.
struct ServiceNote: View {
    let service: ServiceController
    let color: Color

    var body: some View {
        if let f = service.failure {
            Text(f.text).font(.callout).foregroundStyle(color).help(f.detail)
        } else if let m = service.message {
            Text(m).font(.callout).foregroundStyle(color).textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// Restarts the service on the bundled kernel when it cannot be upgraded in place, after a
/// one-line confirmation.
struct RestartKernelButton: View {
    let service: ServiceController
    let store: KernelStore
    @State private var confirming = false

    var body: some View {
        Button(L("重启内核")) { confirming = true }
            .disabled(service.busy)
            .confirmationDialog(L("代理会断开几秒"), isPresented: $confirming) {
                Button(L("重启内核")) { service.restartKernel(config: store.configPath) }
                Button(L("取消"), role: .cancel) {}
            }
    }
}
