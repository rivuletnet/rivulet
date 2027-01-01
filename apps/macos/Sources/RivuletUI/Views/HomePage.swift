import RivuletControl
import SwiftUI
/// Whether the kernel runs, in the words of the home page and the menu bar.
public enum RunState: Equatable, Sendable {
    case running
    case connecting
    case starting(String)
    case stopped(String?)
    case failed(String)

    @MainActor
    public static func of(_ store: KernelStore) -> RunState {
        let service = store.service
        if store.status.isOpen {
            if store.standby { return .stopped(nil) }
            if service?.waitingForKernel == true, store.info == nil { return .connecting }
            return .running
        }
        if service?.state == .awaitingApproval { return .starting(L("等待在“系统设置 > 通用 > 登录项与扩展”里允许")) }
        if store.stoppedOnPurpose || store.standby || service?.state == .off { return .stopped(nil) }
        let reason: String? = if case .retrying(let r) = store.status { r } else { nil }
        if service?.state == .on {
            // launchd and the kernel take a moment; after that a missing kernel is a failure.
            if let since = service?.startedAt, Date().timeIntervalSince(since) < 30 { return .starting(L("正在启动")) }
            if service?.waitingForKernel == true { return .connecting }
            return .failed(reason ?? L("服务在运行，但没有应答"))
        }
        if store.reaching { return .connecting }
        return .stopped(reason)
    }

    var title: String {
        switch self {
        case .running: TextTable.text(.word, "tailscale_state.running")
        case .connecting: L("正在连接")
        case .starting: L("正在启动")
        case .stopped: L("已停止")
        case .failed: L("出错")
        }
    }

    var color: Color {
        switch self {
        case .running: Theme.ok
        case .connecting, .starting: Theme.temporary
        case .stopped: Theme.t4
        case .failed: Theme.danger
        }
    }
}

/// First run and disconnected states take the place of the live overview.
struct HomePage: View {
    @Bindable var model: WindowModel

    var body: some View {
        let state = RunState.of(model.store)
        let running = state == .running
        ZStack {
            if running, model.home != .waiting {
                // Its blocks come in one by one (`arrives`).
                MacOverview(model: model).safeAreaInset(edge: .top, spacing: 0) { NotificationOffer() }
                    .transition(.homeFigures)
            } else if running {
                HomeReading().transition(.inTurn)
            } else {
                KernelUnavailable(store: model.store, state: state, startup: model.startup) { model.page = .config }
                    .transition(.inTurn)
                    .task(id: state) { await model.readStartup() }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .animation(.smooth(duration: 0.24), value: running && model.home != .waiting)
        .onChange(of: running, initial: true) { model.updateHome(running: running) }
    }
}

/// The kernel runs and its figures are being read, which is hardly ever long enough to say.
private struct HomeReading: View {
    @State private var late = false

    var body: some View {
        ProgressView().controlSize(.small).opacity(late ? 1 : 0)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .task {
                try? await Task.sleep(for: .milliseconds(500))
                withAnimation(.smooth(duration: 0.2)) { late = true }
            }
    }
}

extension WindowModel {
    /// Keep the toolbar from starting a different configuration under the first-run flow.
    var setupGuide: ServiceController? { store.setupGuide }
}

extension KernelStore {
    var setupGuide: ServiceController? {
        guard let service else { return nil }
        let fresh = service.state == .off && RunState.of(self) == .stopped(nil) && !service.hasConfig
        return service.firstRun.show(fresh: fresh) ? service : nil
    }
}

extension RunState {
    /// The window's subtitle on the home page: only why there is no start/stop button,
    /// when there is none. The state itself is the page's (the running page's figures, or
    /// the stopped page's title), so it is not said twice.
    func subtitle(note: String? = nil) -> String {
        note ?? ""
    }
}

/// The home page's toolbar control for the kernel: a labeled button, never a switch (a
/// switch does not fit the toolbar's glass). Hidden when the app cannot start or stop the
/// kernel; the subtitle says why.
public enum KernelControl: Equatable, CaseIterable, Sendable {
    case start, stop, connecting, starting, updating, approval, hidden

    @MainActor
    public static func of(_ store: KernelStore, _ state: RunState) -> KernelControl {
        if store.service?.uninstalling == true { return .hidden }
        if store.service?.upgrade == .running { return .updating }
        guard let service = store.service, service.switchable || service.state == .awaitingApproval else {
            return store.service?.busy == true ? .starting : .hidden
        }
        if service.state == .awaitingApproval { return .approval }
        switch state {
        case .starting: return .starting
        case .connecting: return .connecting
        // Also where the kernel does not answer: it may still hold the network.
        case .running, .failed: return .stop
        case .stopped: return .start
        }
    }

    /// The button's title and symbol, for the states that show them.
    public var face: (title: String, symbol: String)? {
        switch self {
        case .start: (L("启动"), "play.fill")
        case .stop: (L("停止"), "stop.fill")
        case .approval: (L("打开系统设置"), "gearshape")
        case .connecting, .starting, .updating, .hidden: nil
        }
    }

    /// A kernel upgrade in words for the subtitle: `正在更新…`, `已更新到 <build>`.
    @MainActor
    public static func upgradeNote(_ store: KernelStore) -> String? {
        switch store.service?.upgrade {
        case .running?: L("正在更新…")
        case .done(let build)?: L("已更新到 %@", build)
        case .failed?: L("更新失败")
        case nil: nil
        }
    }

    /// Why there is no button, in a few words for the subtitle.
    @MainActor
    public static func unavailableReason(_ store: KernelStore) -> String? {
        guard let service = store.service else { return L("由别的方式启动") }
        if service.busy || service.switchable || service.state == .awaitingApproval { return nil }
        switch service.state {
        case .commandLine: return L("由命令行装的服务运行")
        case .unavailable: return service.env.inBundle ? L("安装包不完整") : L("不是从 Rivulet.app 运行的")
        default: return nil
        }
    }

    @MainActor
    func perform(_ store: KernelStore) {
        guard let service = store.service else { return }
        switch self {
        case .start: service.set(true)
        case .stop: service.set(false)
        case .approval: service.registry.openApprovalSettings()
        case .connecting, .starting, .updating, .hidden: break
        }
    }
}

/// The toolbar button: 启动 prominent, 停止 plain, a spinner while starting.
public struct KernelButton: View {
    let control: KernelControl
    let action: () -> Void

    public init(control: KernelControl, action: @escaping () -> Void) {
        self.control = control
        self.action = action
    }

    public var body: some View {
        switch control {
        case .start:
            Button(action: action) { face }
                .labelStyle(.titleAndIcon)
                .buttonStyle(.glassProminent)
                .help(L("启动（系统服务，开机自动运行）"))
        case .stop:
            Button(action: action) { face }
                .labelStyle(.titleAndIcon)
                .buttonStyle(.glass)
                .help(L("停止，撤销对网络的改动"))
        case .connecting, .starting, .updating:
            HStack(spacing: 6) {
                ProgressView().controlSize(.small)
                Text(control == .updating ? L("正在更新…") : control == .connecting ? L("正在连接…") : L("正在启动…"))
                    .foregroundStyle(Theme.t2)
            }
            .padding(.horizontal, 8)
            .accessibilityElement(children: .combine)
        case .approval:
            Button(action: action) { face }
                .labelStyle(.titleAndIcon)
                .buttonStyle(.glass)
                .help(L("在“系统设置 > 通用 > 登录项与扩展”里允许 Rivulet 在后台运行"))
        case .hidden:
            EmptyView()
        }
    }

    @ViewBuilder var face: some View {
        if let f = control.face { Label(f.title, systemImage: f.symbol) }
    }
}

/// In place of the data while the kernel does not run: why, and the way to start it.
struct KernelUnavailable: View {
    let store: KernelStore
    let state: RunState
    /// The configuration it starts on, and what opens the page of them.
    let startup: String?
    let openStartup: () -> Void

    var body: some View {
        let service = store.service
        ContentUnavailableView {
            Label(title, systemImage: symbol)
        } description: {
            Text(description)
        } actions: {
            // Starting and approving are the toolbar's button, in one place on every state.
            if state == .connecting || KernelControl.of(store, state) == .starting {
                ProgressView().controlSize(.small)
            }
            if let service, service.firstRun.step == .later, !service.hasConfig {
                Button(L("继续设置")) { service.firstRun.resume() }
            } else if case .stopped = state, let startup {
                Button(action: openStartup) {
                    StartupLabel(name: startup).padding(.horizontal, 8).frame(minHeight: 32).contentShape(Capsule())
                }
                .buttonStyle(.plain).workspaceGlass(Capsule()).padding(.vertical, 6)
            }
            if let open = store.openSettings {
                Button(L("系统服务设置…")) { open(.service) }
                    .buttonStyle(.link)
            }
        }
    }

    private var title: String {
        switch state {
        case .running: TextTable.text(.word, "tailscale_state.running")
        case .connecting, .starting: state.title
        case .stopped: store.standby || store.stoppedOnPurpose ? L("已停止") : L("没有运行")
        case .failed: L("没有应答")
        }
    }

    private var symbol: String {
        switch state {
        case .running: "checkmark.circle"
        case .connecting, .starting: "hourglass"
        case .stopped: "power"
        case .failed: "exclamationmark.triangle"
        }
    }

    /// What starting asks the password for, when it does.
    private var password: String? {
        guard let service = store.service, service.state == .off, service.adminMode else { return nil }
        return L("管理员密码用来%@", ServiceFailure.Step.install.purpose)
    }

    private var description: String {
        var lines: [String] = []
        switch state {
        case .running, .connecting: break
        case .starting(let why), .failed(let why): lines.append(why)
        case .stopped(let why): lines.append(why ?? password ?? L("流量现在不经过 Rivulet"))
        }
        if let m = store.service?.note { lines.append(m) }
        if let service = store.service, !service.switchable, !service.busy { lines.append(service.help) }
        return lines.joined(separator: "\n")
    }
}
