import AppKit
import RivuletControl
import SwiftUI
import UserNotifications

/// Keep local preferences separate from changes to this Mac's running service.
public struct SettingsPaneView: View {
    let pane: SettingsPane?
    @Bindable var settings: AppSettings
    let store: KernelStore
    let showUpdate: () -> Void
    @State private var showingLicenses = false
    private var licenseTitle: String { TextTable.text(.message, "open_source_licenses") }
    @State private var managingAccounts = false
    @State private var highlighted: SettingsPane?
    @State private var preview: NotificationTopic?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(pane: SettingsPane?, settings: AppSettings, store: KernelStore, showUpdate: @escaping () -> Void = {}) {
        self.showUpdate = showUpdate
        self.pane = pane
        self.settings = settings
        self.store = store
    }

    public var body: some View {
        GeometryReader { geometry in
            let paired = geometry.size.width >= 652
            let compact = geometry.size.height < 564 || geometry.size.width < 734
            let layout = paired ? AnyLayout(HStackLayout(alignment: .top, spacing: 16))
                                : AnyLayout(VStackLayout(alignment: .leading, spacing: 14))
            ScrollViewReader { scroller in
                ScrollView {
                    GlassEffectContainer(spacing: 0) {
                        layout {
                            sections(compact: compact)
                        }
                    }
                    .frame(maxWidth: paired ? 920 : 520)
                    .padding(compact ? 14 : 20)
                    .frame(maxWidth: .infinity)
                }
                // Not under the title and the toolbar's buttons, which have no background.
                .clipped()
                .task(id: pane) {
                    guard let pane else { return }
                    await Task.yield()
                    guard !Task.isCancelled else { return }
                    scroller.scrollTo(pane, anchor: .center)
                    highlighted = pane == .about ? .service : pane
                    try? await Task.sleep(for: .seconds(1.8))
                    if !Task.isCancelled { highlighted = nil }
                }
            }
        }
        .portForm(store: store, listener: .panel)
        .sheet(isPresented: $showingLicenses) { LicenseList() }
        .sheet(isPresented: $managingAccounts) { PanelAccountsSheet(store: store) }
    }

    @ViewBuilder private func sections(compact: Bool) -> some View {
        VStack(spacing: compact ? 11 : 14) {
            section(.general) {
                SettingsPreview(store: store, display: settings.menuBarDisplay, topic: preview, compact: compact)
                AppearanceSettings(settings: settings, installing: store.service?.busy == true, compact: compact)
            }
            section(.service) {
                AppDetails(store: store, compact: compact, showUpdate: showUpdate).id(SettingsPane.about)
                Divider().padding(.horizontal, 16)
                if store.update != nil {
                    Toggle(isOn: Binding(get: { store.updatesDaily }, set: { store.setUpdatesDaily($0) })) {
                        HStack {
                            Text(TextTable.text(.message, "update.daily"))
                            Spacer()
                        }
                    }
                    .toggleStyle(.switch).controlSize(.small).frame(height: 36).padding(.horizontal, 16)
                    .disabled(!store.status.isOpen)
                    Divider().padding(.horizontal, 16)
                }
                Button { showingLicenses = true } label: {
                    HStack {
                        Text(licenseTitle)
                        Spacer()
                        Image(systemName: "chevron.right").font(.caption.weight(.medium)).foregroundStyle(Theme.t4)
                    }.frame(height: 36).contentShape(Rectangle())
                }
                .buttonStyle(OverviewButtonStyle()).padding(.horizontal, 16)
                Divider().padding(.horizontal, 16)
                KernelSettings(store: store, compact: compact)
            }
            section(.panel) {
                RemoteSettings(store: store) { managingAccounts = true }
            }
        }
        .frame(maxWidth: .infinity)
        VStack(spacing: compact ? 11 : 14) {
            section(.notifications) {
                NotificationSettings(settings: settings, updates: store.update != nil, preview: $preview, compact: compact)
            }
            // A kernel older than the app pairs with nothing.
            if store.links != nil || !store.status.isOpen {
                section(.devices) { PairedDevices(store: store) }
            }
        }
        .frame(maxWidth: .infinity)
    }

    private func section(_ item: SettingsPane, @ViewBuilder content: () -> some View) -> some View {
        let shape = RoundedRectangle(cornerRadius: 18, style: .continuous)
        return VStack(spacing: 0, content: content)
            .frame(maxWidth: .infinity, alignment: .leading)
            .clipShape(shape)
            .workspaceGlass(shape)
            .overlay {
                shape.strokeBorder(highlighted == item ? Theme.accent : .clear, lineWidth: 2)
                    .animation(reduceMotion ? nil : .easeOut(duration: 0.22), value: highlighted)
                    .allowsHitTesting(false)
            }
            .id(item)
    }
}

private struct AppearanceSettings: View {
    @Bindable var settings: AppSettings
    /// Installing the service turns on opening at login.
    let installing: Bool
    let compact: Bool
    @State private var login = LoginItem.state
    @State private var loginMessage: String?

    private var menuDisplay: some View {
        Picker(L("菜单栏"), selection: $settings.menuBarDisplay) {
            Text(L("图标")).tag(MenuBarDisplay.icon)
            Text(L("图标和网速")).tag(MenuBarDisplay.iconAndSpeed)
            Text(L("网速")).tag(MenuBarDisplay.speed)
        }.labelsHidden()
    }
    private let bundled = Bundle.main.bundleURL.pathExtension == "app"

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Text(L("菜单栏")).font(.headline).fixedSize()
                Spacer(minLength: 0)
                ViewThatFits(in: .horizontal) {
                    menuDisplay.pickerStyle(.segmented).fixedSize()
                    menuDisplay.pickerStyle(.menu)
                }
                .controlSize(compact ? .small : .regular)
            }
            .frame(height: compact ? 39 : 48)
            Divider()
            HStack(spacing: 8) {
                Text(L("语言")).accessibilityHidden(true)
                Spacer()
                Picker(L("语言"), selection: $settings.language) {
                    Text(L("跟随系统")).tag(RivuletLanguage.system)
                    ForEach(RivuletLanguage.allCases, id: \.self) { language in
                        Text(language.nativeName).tag(language.rawValue)
                    }
                }
                .labelsHidden().controlSize(.small).fixedSize()
            }
            .frame(minHeight: compact ? 36 : 42)
            if RivuletLanguage.resolve(settings.language) != .current {
                Text(L("重新打开 Rivulet 后生效"))
                    .font(.caption).foregroundStyle(Theme.t3)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 8)
            }
            Divider()
            HStack(spacing: 8) {
                Text(L("渐变")).accessibilityHidden(true)
                Spacer(minLength: 0)
                WashColors(dot: 16, cell: 26).padding(.trailing, -5)
            }
            .font(.system(size: 13)).frame(height: compact ? 36 : 42)
            Divider()
            HStack(spacing: 8) {
                Text(L("明显程度")).accessibilityHidden(true)
                Spacer(minLength: 24)
                WashStrength()
            }
            .font(.system(size: 13)).padding(.top, compact ? 10 : 13).padding(.bottom, compact ? 5 : 7)
            Divider()
            HStack(spacing: 6) {
                Text(L("登录时打开"))
                if bundled, let warning = loginMessage ?? login.warning {
                    Button { LoginItem.openSettings() } label: {
                        Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Theme.reject)
                            .frame(width: 22, height: 22).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).help(warning).accessibilityLabel(warning)
                }
                Spacer()
                Toggle(L("登录时打开"), isOn: Binding(get: { login.enabled }, set: { on in
                    loginMessage = LoginItem.set(on)
                    login = LoginItem.state
                }))
                .labelsHidden().toggleStyle(.switch).controlSize(.small).disabled(!bundled)
                .help(bundled ? loginMessage ?? login.warning ?? L("登录时打开 Rivulet") : L("不是从 App 包运行，用不了登录时打开"))
            }
            .font(.system(size: 13)).frame(height: compact ? 36 : 42)
        }
        .padding(.horizontal, 16)
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            loginMessage = nil
            login = LoginItem.state
        }
        .onChange(of: installing) { login = LoginItem.state }
    }
}

private struct NotificationSettings: View {
    let settings: AppSettings
    /// Whether this build looks for newer versions.
    let updates: Bool
    @Binding var preview: NotificationTopic?
    let compact: Bool
    @State private var hovering: NotificationTopic?
    @FocusState private var focused: NotificationTopic?
    @State private var permission: UNAuthorizationStatus?
    @State private var activation = 0

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(L("通知")).font(.headline).foregroundStyle(Theme.t1)
                Spacer()
                if permission == .notDetermined {
                    Button(L("允许…")) { ask() }.controlSize(.small)
                } else if permission == .denied {
                    NotificationPermissionLabel(status: .denied)
                    Button(L("去设置")) { NotificationPermission.openSystemSettings() }.controlSize(.small)
                } else if let permission { NotificationPermissionLabel(status: permission) }
            }
            .font(.system(size: 12)).foregroundStyle(Theme.t3).frame(height: compact ? 29 : 35)
            Text(TextTable.text(.level, "needs_you"))
                .font(.system(size: 12, weight: .medium)).foregroundStyle(Theme.t3).padding(.top, 4).padding(.bottom, 3)
            ForEach(NotificationTopic.needsYou, id: \.self) { item in
                row(item)
                if item != NotificationTopic.needsYou.last { Divider().padding(.leading, 30) }
            }
            Divider().padding(.vertical, compact ? 4 : 6)
            row(.tellsWhy)
            Divider().padding(.vertical, compact ? 4 : 6)
            Text(L("应用消息")).font(.system(size: 12, weight: .medium)).foregroundStyle(Theme.t3).padding(.vertical, 4)
            let messages = NotificationTopic.messages.filter { updates || $0 != .update }
            ForEach(messages, id: \.self) { item in
                row(item)
                if item != messages.last { Divider().padding(.leading, 30) }
            }
        }
        .padding(.horizontal, 16).padding(.vertical, 10)
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            activation += 1
        }
        .task(id: activation) {
            guard SystemNotificationCenter.available else { return }
            let status = await NotificationPermission.status
            if !Task.isCancelled { permission = status }
        }
        .task(id: hovering ?? focused) {
            let target = hovering ?? focused
            if let target {
                try? await Task.sleep(for: .milliseconds(200))
                if !Task.isCancelled { preview = target }
            } else { preview = nil }
        }
    }

    private func ask() {
        UserDefaults.standard.set(true, forKey: NotificationPermission.offeredKey)
        Task {
            await NotificationPermission.askOnce()
            permission = await NotificationPermission.status
        }
    }

    private func row(_ item: NotificationTopic) -> some View {
        Toggle(isOn: Binding(get: { settings.notifies(item) }, set: {
            settings.setNotifies(item, $0)
            if $0 && permission == .notDetermined { ask() }
        })) {
            HStack(spacing: 10) {
                GlyphView(item.glyph).font(.system(size: 14)).frame(width: 20).foregroundStyle(Theme.t2)
                    .accessibilityHidden(true)
                Text(item.title)
                Spacer(minLength: 0)
            }
        }
        .toggleStyle(.switch).controlSize(.small).font(.system(size: 13))
        .frame(height: compact ? 33 : 37).contentShape(Rectangle())
        .focused($focused, equals: item)
        .onHover { inside in
            if inside { hovering = item } else if hovering == item { hovering = nil }
        }
        .accessibilityHint(L("通知示例，%@", item.example))
    }
}

private struct RemoteSettings: View {
    let store: KernelStore
    let accounts: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let settings = store.device?.settings {
                let controls = PanelBindings(store: store, settings: settings)
                Toggle(isOn: controls.enabled) {
                    HStack {
                        Text(L("远程面板")).font(.headline)
                        Spacer()
                        if store.deviceBusy { ProgressView().controlSize(.mini) }
                    }
                }
                .toggleStyle(.switch).controlSize(.small).frame(height: 36)
                if let panel = controls.panel {
                    HStack(spacing: 8) {
                        Picker(L("监听"), selection: controls.localNetwork) {
                            Text(TextTable.text(.objectKind, "device")).tag(false)
                            Text(TextTable.text(.word, "link_path.lan")).tag(true)
                        }
                        .labelsHidden().pickerStyle(.segmented).fixedSize().help(panel.listen)
                        Spacer(minLength: 0)
                        Text(L("端口")).foregroundStyle(Theme.t3)
                        PortField(store: store, listener: .panel, port: panel.port)
                            .labelsHidden().textFieldStyle(.roundedBorder).frame(width: 70)
                            .multilineTextAlignment(.center)
                    }
                    .frame(height: 39).padding(.bottom, 4)
                    if let address = DeviceShape.panelAddress(settings, local: LocalAddress.ipv4(gateway: store.info?.network?.gateway)) {
                        Divider()
                        HStack(spacing: 4) {
                            Link(address.absoluteString, destination: address)
                                .monospacedDigit().lineLimit(1).truncationMode(.middle).pointerStyle(.link)
                            Spacer(minLength: 0)
                            Button(L("拷贝网址"), systemImage: "doc.on.doc") { copy([address.absoluteString]) }
                                .labelStyle(.iconOnly).foregroundStyle(Theme.t3).buttonStyle(.plain).help(L("拷贝网址"))
                        }
                        .frame(height: 36)
                    }
                    Divider()
                    Button(action: accounts) {
                        let count = DeviceShape.accounts(settings)
                        HStack {
                            Text(L("账户"))
                            Spacer()
                            Text(count == 0 ? L("添加账户") : RivuletLanguage.current.count(.accounts, count))
                                .foregroundStyle(count == 0 ? Theme.accentText : Theme.t3)
                            Image(systemName: "chevron.right").font(.caption.weight(.medium)).foregroundStyle(Theme.t4)
                        }
                        .frame(height: 36).contentShape(Rectangle())
                    }
                    .buttonStyle(OverviewButtonStyle())
                }
            } else {
                LabeledContent(L("远程面板"), value: store.status.isOpen || store.reaching ? L("读取中") : L("没有连上"))
                    .frame(height: 39)
            }
            if let error = store.deviceError {
                Label(error, systemImage: "exclamationmark.triangle").font(.callout)
                    .foregroundStyle(Theme.danger).fixedSize(horizontal: false, vertical: true)
            }
        }
        .disabled(store.deviceBusy || !store.status.isOpen)
        .padding(.horizontal, 16).padding(.vertical, 9)
        .animation(reduceMotion ? nil : .easeOut(duration: 0.18),
                   value: store.device.flatMap { DeviceShape.panel($0.settings) } != nil)
    }
}

private struct AppDetails: View {
    let store: KernelStore
    let compact: Bool
    let showUpdate: () -> Void
    @State private var copied = false
    private let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? L("开发版")
    private let build = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String

    var body: some View {
        HStack(spacing: 12) {
            RivuletAppIcon(size: compact ? 36 : 41)
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 7) {
                        Text("Rivulet").font(.headline)
                        Text(version).font(.callout).foregroundStyle(Theme.t3).help(build ?? version)
                    }
                    if let bytes = WindowModel.ownFootprint() {
                        Text(L("App 内存  %@", Format.bytes(Double(bytes)))).font(.system(size: 12)).foregroundStyle(Theme.t3)
                    }
                }
                Spacer(minLength: 0)
                if let update = store.update {
                    VStack(alignment: .trailing, spacing: 3) {
                        if let text = update.text {
                            Text(text).font(.system(size: 12)).monospacedDigit().foregroundStyle(Theme.t3).lineLimit(1)
                        }
                        UpdateButton(update: update, store: store, show: showUpdate)
                    }
                    .fixedSize()
                }
            }
            Button {
                let release = build.map { "\(version) (\($0))" } ?? version
                copy(["Rivulet \(release)", L("内核 %@", store.kernelBuild ?? "—")])
                copied = true
            } label: {
                Image(systemName: copied ? "checkmark" : "doc.on.doc")
                    .foregroundStyle(copied ? Theme.ok : Theme.t3)
                    .frame(width: 28, height: 28).contentShape(Rectangle())
            }
            .buttonStyle(OverviewButtonStyle(horizontalInset: 0))
            .accessibilityLabel(L("拷贝版本信息")).help(L("拷贝版本信息"))
            .task(id: copied) {
                if copied {
                    try? await Task.sleep(for: .seconds(1.4))
                    if !Task.isCancelled { copied = false }
                }
            }
        }
        .padding(.horizontal, 14).padding(.vertical, compact ? 10 : 13)
    }
}

/// What can be done about the update now.
private struct UpdateButton: View {
    let update: UpdateLook
    let store: KernelStore
    let show: () -> Void

    var body: some View {
        Group {
            switch update {
            case .ready: Button(L("更新…"), action: show)
            case .found, .incomplete: Button(TextTable.text(.message, "update.download")) { store.fetchUpdate() }
            case .downloading: Button(L("取消")) { store.cancelUpdate() }
            case .unknown, .checking, .current, .unchecked: Button(L("检查更新")) { store.checkUpdate() }
            }
        }
        .controlSize(.small).disabled(!store.status.isOpen || update == .checking)
    }
}
