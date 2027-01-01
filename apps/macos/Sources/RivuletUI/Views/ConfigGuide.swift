import AppKit
import RivuletControl
import SwiftUI
import UserNotifications

/// First use owns the window until the service is ready or the user leaves.
struct ConfigGuide: View {
    let model: WindowModel
    private var store: KernelStore { model.store }
    let service: ServiceController
    private var guide: FirstRun { service.firstRun }

    @State private var pairing: PairingModel?
    @State private var permission: UNAuthorizationStatus?
    @AppStorage(NotificationPermission.offeredKey) private var offered = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var stage: Int {
        switch guide.step {
        case .review: 1
        case .confirm: 2
        default: 0
        }
    }

    private var title: String {
        switch guide.step {
        case .review: L("连接网络")
        case .confirm: confirmed ? L("已连接") : L("正在连接")
        default: L("从哪里开始？")
        }
    }

    var body: some View {
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 0) {
                RivuletAppIcon(size: 60).padding(.bottom, 12)
                Text("Rivulet").font(.system(size: 23, weight: .semibold))
                Spacer().frame(height: 40)
                ForEach(Array([L("导入配置"), L("连接网络"), L("开始使用")].enumerated()), id: \.offset) { i, name in
                    let completed = stage > i || (i == 2 && confirmed)
                    HStack(spacing: 12) {
                        ZStack {
                            Circle().fill(i == stage ? Color.accentColor : Color.secondary.opacity(0.10))
                            if completed {
                                Image(systemName: "checkmark").fontWeight(.semibold)
                            } else { Text("\(i + 1)").monospacedDigit() }
                        }.frame(width: 25, height: 25)
                        .foregroundStyle(i == stage ? Theme.onAccent : completed ? Color.accentColor : .secondary)
                        Text(name).fontWeight(i == stage ? .semibold : .regular)
                            .foregroundStyle(i == stage ? .primary : .secondary)
                    }.accessibilityElement(children: .combine).accessibilityAddTraits(i == stage ? .isSelected : [])
                    if i < 2 { Rectangle().fill(.separator).frame(width: 1, height: 16).padding(.leading, 12) }
                }
                Spacer()
                if guide.step != .confirm {
                    Button(L("稍后再说")) { guide.later() }.buttonStyle(.link)
                }
            }
            .padding(.vertical, 38).padding(.leading, 36)
            .frame(width: 220, alignment: .leading)
            Divider()
            VStack(spacing: 0) {
                GeometryReader { geo in
                    ScrollView {
                        VStack(alignment: .leading, spacing: 20) {
                            Text(title).font(.system(size: 24, weight: .semibold))
                            Group {
                                switch guide.step {
                                case .input: input
                                case .review: review
                                case .confirm: confirmation
                                default: EmptyView()
                                }
                            }
                            .transition(reduceMotion ? .identity : .opacity)
                            if guide.step != .input, let error = guide.error {
                                Label(error, systemImage: "exclamationmark.circle").foregroundStyle(Theme.danger).textSelection(.enabled)
                            }
                        }
                        .frame(maxWidth: 548, alignment: .leading)
                        .padding(.horizontal, 34).padding(.vertical, 26)
                        .frame(maxWidth: .infinity, minHeight: geo.size.height)
                    }
                    .scrollBounceBehavior(.basedOnSize)
                    .id(stage)
                }
                // What goes on stays in sight however low the window is.
                if guide.step != .input {
                    actions.controlSize(.large)
                        .frame(maxWidth: 548)
                        .padding(.horizontal, 34).padding(.vertical, 16)
                        .frame(maxWidth: .infinity)
                }
            }
        }
        .background { WorkspaceBackground(style: .directory).ignoresSafeArea() }
        .navigationTitle("")
        .animation(reduceMotion ? nil : .smooth(duration: 0.19), value: stage)
    }

    private var input: some View {
        @Bindable var guide = guide
        return VStack(alignment: .leading, spacing: 14) {
            MacImportSource(
                text: $guide.text, busy: guide.loading || guide.sealed?.busy == true, next: L("继续"), error: guide.error, sealed: guide.sealed, open: pick
            ) {
                if guide.sealed != nil { guide.open(service) } else { guide.preview(.text(guide.text), service: service) }
            } clear: {
                guide.leave(.input)
                guide.text = ""
            }
            if service.env.example != nil {
                option(TextTable.text(.message, "guide_follow"), glyph: AppObject.followedConfig.glyph) { guide.follow(service) }
            }
            if let path = service.env.existingConfig() {
                option(L("现有配置"), glyph: "folder", detail: (path as NSString).abbreviatingWithTildeInPath) {
                    guide.preview(.existing(path), service: service)
                }
            }
            if let path = service.env.example {
                option(L("使用示例"), glyph: AppObject.config.glyph, detail: L("仅直连")) {
                    guide.preview(.example(path), service: service)
                }
            }
            NearbyLine(model.sharing)
        }
        .receivesNearby(model.sharing)
    }

    private func option(_ title: String, glyph: Glyph, detail: String? = nil, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 12) {
                GlyphView(glyph).font(.title2).foregroundStyle(Color.accentColor).frame(width: 26)
                VStack(alignment: .leading, spacing: 3) {
                    Text(title).fontWeight(.medium)
                    if let detail {
                        Text(detail).font(.callout).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle).help(detail)
                    }
                }
                Spacer()
                Image(systemName: "chevron.right").foregroundStyle(.tertiary)
            }
            .padding(.horizontal, 14).frame(minHeight: 54).modifier(FocusSurface())
            .contentShape(Rectangle())
        }.buttonStyle(.plain).disabled(guide.loading)
    }

    private func pick() {
        let panel = NSOpenPanel()
        panel.message = L("选择配置或节点列表（UTF-8 文本）")
        if panel.runModal() == .OK, let url = panel.url { guide.preview(.file(url), service: service) }
    }

    private var review: some View {
        @Bindable var guide = guide
        return VStack(alignment: .leading, spacing: 22) {
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 12) {
                    GlyphView(object).font(.title2).foregroundStyle(Color.accentColor).frame(width: 26)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(name).fontWeight(.medium).lineLimit(1).truncationMode(.middle)
                        if let contents { Text(contents).font(.callout).foregroundStyle(.secondary) }
                    }
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 14).frame(minHeight: 58)
                let skipped = guide.profile.map { ImportPlan.skippedLines($0.preview) } ?? []
                if !skipped.isEmpty {
                    Divider().padding(.leading, 52)
                    RowDisclosure {
                        VStack(alignment: .leading, spacing: 4) {
                            ForEach(skipped.indices, id: \.self) { index in
                                let line = skipped[index]
                                Text("\(line.name)  \(line.kind) · \(line.reason)")
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 10)
                    } label: {
                        Text(L("跳过 %@ 项", skipped.count)).padding(.vertical, 10)
                    }
                    .font(.callout).foregroundStyle(.secondary).padding(.horizontal, 14)
                }
            }
            .modifier(FocusSurface())
            VStack(alignment: .leading, spacing: 0) {
                ForEach(FirstRun.Mode.allCases, id: \.self) { mode in
                    if mode != FirstRun.Mode.allCases.first { Divider().padding(.leading, 44) }
                    way(mode)
                }
            }
            .modifier(FocusSurface())
            .accessibilityElement(children: .contain).accessibilityLabel(L("接管方式"))
            if store.status.isOpen { Text(L("另一个 Rivulet 正在运行，请先停止它。")).foregroundStyle(Theme.danger) }
        }
    }

    @ViewBuilder private var actions: some View {
        if guide.step == .review {
            HStack {
                Button(L("返回")) { guide.leave(.input) }
                Spacer()
                if service.adminMode {
                    Text(L("管理员密码用来%@", ServiceFailure.Step.install.purpose)).font(.callout).foregroundStyle(.secondary)
                }
                Button(L("安装并启动…")) { guide.install(service) }.keyboardShortcut(.defaultAction)
                    .buttonStyle(.borderedProminent).disabled(service.busy || store.status.isOpen)
                    .help(L("安装到 %@，并启动开机运行的系统服务", ServiceEnvironment.systemConfig))
            }
        } else {
            HStack {
                Spacer()
                Button(L("进入首页")) {
                    // Whoever saw the row and went on was asked.
                    if confirmed { offered = true }
                    guide.leave(.finished)
                }.buttonStyle(.borderedProminent).keyboardShortcut(.defaultAction)
            }
        }
    }

    private func way(_ mode: FirstRun.Mode) -> some View {
        let chosen = guide.mode == mode
        return Button { guide.mode = mode } label: {
            HStack(spacing: 12) {
                Image(systemName: chosen ? "checkmark.circle.fill" : "circle").font(.title3)
                    .foregroundStyle(chosen ? Color.accentColor : Theme.t4)
                Text(mode.title).fontWeight(.medium)
                Spacer(minLength: 12)
                Text(reach(mode)).font(.callout).foregroundStyle(.secondary)
            }
            .padding(.horizontal, 14).frame(height: 46).contentShape(Rectangle())
        }
        .buttonStyle(.plain).accessibilityAddTraits(chosen ? .isSelected : [])
    }

    private func reach(_ mode: FirstRun.Mode) -> String {
        switch mode {
        case .proxy: TextTable.text(.message, "guide_reach_proxy")
        case .tun: TextTable.text(.message, "guide_reach_tun")
        case .manual: TextTable.text(.message, "guide_reach_manual")
        }
    }

    private var object: AppObject {
        if guide.following { return .followedConfig }
        return guide.source?.remote == true ? .subscription : .config
    }

    /// Never the address: it may hold a token.
    private var name: String {
        if guide.following { return TextTable.text(.message, "guide_follow") }
        switch guide.source {
        case .text(let text)?:
            if let host = ImportModel.address(text).flatMap(URL.init(string:))?.host() { return guide.profile?.name ?? host }
        case .file(let url)?: return url.lastPathComponent
        case .existing(let path)?: return (path as NSString).abbreviatingWithTildeInPath
        case .example?: return L("使用示例")
        case nil: break
        }
        return guide.profile?.name ?? (guide.profile?.nodesOnly == true ? TextTable.text(.objectKind, "node") : L("配置"))
    }

    private var contents: String? {
        guard let result = guide.profile else { return guide.legacy ? L("旧版 Rivulet 配置") : nil }
        if case .example? = guide.source { return L("仅直连") }
        return ProfileWords.contents(result)
    }

    private var ready: Bool {
        service.state == .on && store.status.isOpen && store.captureLook != nil && store.device != nil
            && store.configPath != nil && !store.captureBusy && !store.deviceBusy
    }

    private var confirmed: Bool { ready && guide.mode.matches(store.capture) && guide.since != nil }

    private var confirmation: some View {
        VStack(alignment: .leading, spacing: 22) {
            if confirmed { connected } else { connecting }
        }
        .task(id: confirmed ? guide.since : nil) {
            guard confirmed else { return }
            if guide.takeFollowing() { model.join(follows: true) }
            store.test(store.groups.prefix(3).map(store.node(of:)))
        }
        // A sheet's content is not told that it goes away, so closing it is what takes the code back.
        .sheet(item: Binding(get: { pairing }, set: { if $0 == nil { pairing?.close() }; pairing = $0 })) { PairingSheet(model: $0) }
    }

    @ViewBuilder private var connected: some View {
        VStack(spacing: 0) {
            line(L("接管"), store.captureLook == nil ? "—" : store.capture.flatMap { CaptureLook.label($0.actual) } ?? L("无法读取"))
            ForEach(store.groups.prefix(3), id: \.self) { group in
                Divider().padding(.leading, 14)
                let node = store.node(of: group)
                line(group, store.outboundName(node)) {
                    if store.role(node) != .block { LatencyLabel(result: store.latency(node), testing: store.isTesting(node)) }
                }
            }
        }
        .modifier(FocusSurface())
        VStack(alignment: .leading, spacing: 10) {
            Text(TextTable.text(.message, "guide_more")).font(.headline)
            VStack(spacing: 0) {
                notifications
                Divider().padding(.leading, 52)
                more(TextTable.text(.message, "guide_phone"), glyph: "iphone") { pairing = PairingModel(store: store) }
                Divider().padding(.leading, 52)
                tailscale
                if let command = service.command {
                    Divider().padding(.leading, 52)
                    HStack(spacing: 12) {
                        Image(systemName: "terminal").font(.title3).foregroundStyle(Color.accentColor).frame(width: 26)
                        CommandRow(command: command)
                    }
                    .padding(.horizontal, 14).frame(height: 46)
                }
            }
            .modifier(FocusSurface())
        }
    }

    private var notifications: some View {
        more(TextTable.text(.message, "notify_problems"), glyph: AppObject.notifications.glyph) {
            switch permission {
            case .denied: Text(L("去设置")).font(.callout).foregroundStyle(Theme.accentText)
            case .notDetermined, nil: Image(systemName: "chevron.right").foregroundStyle(.tertiary)
            default: Image(systemName: "checkmark.circle.fill").foregroundStyle(Theme.ok).accessibilityLabel(L("已打开"))
            }
        } action: {
            offered = true
            if permission == .denied {
                NotificationPermission.openSystemSettings()
                return
            }
            Task {
                await NotificationPermission.askOnce()
                permission = await NotificationPermission.status
            }
        }
        .disabled(permission == nil || permission == .authorized || permission == .provisional)
        .task { permission = await NotificationPermission.status }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            Task { permission = await NotificationPermission.status }
        }
    }

    private var tailscale: some View {
        let added = store.endpoints.contains { $0.type == EndpointKind.tailscale }
        let status = store.tailscale.first
        return more("Tailscale", glyph: AppObject.tailscale.glyph) {
            if status?.state == .running {
                Image(systemName: "checkmark.circle.fill").foregroundStyle(Theme.ok).accessibilityLabel(Labels.tailscaleState(.running))
            } else {
                if let status { Text(Labels.tailscaleState(status.state)).font(.callout).foregroundStyle(.secondary) }
                Image(systemName: "chevron.right").foregroundStyle(.tertiary)
            }
        } action: { model.settingUpTailscale = true }
        .disabled(status?.state == .running || added && status == nil)
    }

    @ViewBuilder private var connecting: some View {
        let state = RunState.of(store)
        if let issue = store.captureLook?.reason ?? store.deviceError ?? store.actionError {
            Text(issue).foregroundStyle(Theme.danger).textSelection(.enabled)
        }
        if let note = service.note { Text(note).foregroundStyle(.secondary) }
        if service.state == .awaitingApproval {
            Button(L("打开系统设置")) { service.registry.openApprovalSettings() }
        } else if !service.busy && service.state == .off {
            Button(L("重试启动…")) { guide.retry(service) }
        } else if case .failed(let reason) = state {
            Text(reason).foregroundStyle(Theme.danger)
            Button(L("重试启动…")) { guide.retry(service) }
        } else if ready {
            Button(L("重试 · %@", guide.mode.title)) { guide.apply(store) }
        } else {
            ProgressView().controlSize(.small)
        }
    }

    private func line(_ title: String, _ value: String, @ViewBuilder trailing: () -> some View = { EmptyView() }) -> some View {
        HStack(spacing: 10) {
            Text(title).foregroundStyle(.secondary).lineLimit(1)
            Spacer(minLength: 16)
            Text(value).lineLimit(1).truncationMode(.middle)
            trailing()
        }
        .padding(.horizontal, 14).frame(height: 42)
        .accessibilityElement(children: .combine)
    }

    private func more(
        _ title: String, glyph: Glyph, @ViewBuilder trailing: () -> some View = { Image(systemName: "chevron.right").foregroundStyle(.tertiary) },
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 12) {
                GlyphView(glyph).font(.title3).foregroundStyle(Color.accentColor).frame(width: 26)
                Text(title).fontWeight(.medium)
                Spacer()
                trailing()
            }
            .padding(.horizontal, 14).frame(height: 46).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}
