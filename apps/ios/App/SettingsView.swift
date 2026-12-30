import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI
import UserNotifications

/// The settings page: how the VPN runs, notifications, the gradient's look and the versions.
/// Notifications have a page of their own; endpoints keep their settings in their forms, the
/// local proxy is in 更多.
struct SettingsView: View {
    @Bindable var model: AppModel
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var onDemand = SharedDefaults.onDemand
    @State private var applePush = SharedDefaults.applePush
    @State private var notifications = NotificationSwitches()
    @State private var copied = false
    @State private var licenses = Screenshot.value("settingsOpen") == "licenses"
    @State private var opened = Screenshot.value("settingsOpen") == "notifications"

    var body: some View {
        ScrollViewReader { scroller in
            WorkspaceForm {
                vpnSection
                Section {
                    NavigationLink {
                        NotificationSettings(model: model, switches: notifications)
                    } label: {
                        LabeledContent {
                            if notifications.permission == .denied { NotificationPermissionLabel(status: .denied).labelStyle(.titleOnly) }
                            else { Text("已开 \(notifications.count) 项").monospacedDigit() }
                        } label: { Text("通知") }
                    }
                }
                appearanceSection
                aboutSection
            }
            .task {
                // For screenshots of the lower half (`-settingsScroll bottom`).
                guard Screenshot.scroll("settings") == "bottom" else { return }
                try? await Task.sleep(for: .seconds(1))
                scroller.scrollTo(Self.about, anchor: .bottom)
            }
        }
        .workspacePage()
        .navigationTitle("设置")
        .navigationBarTitleDisplayMode(.inline)
        .navigationDestination(isPresented: $licenses) { licensePage }
        .navigationDestination(isPresented: $opened) { NotificationSettings(model: model, switches: notifications) }
        .task { await notifications.refresh() }
    }

    private var vpnSection: some View {
        Section {
            Toggle("保持连接", isOn: $onDemand)
                .onChange(of: onDemand) { _, on in
                    SharedDefaults.onDemand = on
                    model.tunnel.onDemandChanged()
                }
            Picker("Apple 推送", selection: $applePush) {
                ForEach(ApplePush.allCases) { Text($0.title).tag($0) }
            }
            .onChange(of: applePush) { _, choice in
                SharedDefaults.applePush = choice
                model.tunnel.applePushChanged()
            }
        } header: {
            HeaderWithTip(
                "VPN",
                tip: "保持连接：断开或换网络时由系统自动重连，在 Rivulet 或控制中心里停止为止。\nApple 推送：系统默认在 Wi-Fi 下进 VPN，移动数据下由系统直连。选「移动数据也接管」后，VPN 重连、启动失败或更新 Rivulet 时，整部手机可能短暂断网。VPN 运行时改它会重新启动。")
        }
    }

    /// How the pages' gradient looks, on this device.
    private var appearanceSection: some View {
        Section("外观") {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 8) { gradientColors }
                VStack(alignment: .leading, spacing: 6) { gradientColors }
            }
            let row = typeSize.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading)) : AnyLayout(HStackLayout(spacing: 20))
            row {
                Text("明显程度").accessibilityHidden(true)
                WashStrength()
            }
        }
    }

    @ViewBuilder private var gradientColors: some View {
        Text("渐变").accessibilityHidden(true).fixedSize()
        Spacer(minLength: 0)
        WashColors(dot: 22, cell: 34).padding(.trailing, -6)
    }

    private var licensePage: some View {
        LicenseList().workspacePage()
            .navigationTitle(TextTable.text(.message, "open_source_licenses"))
            .navigationBarTitleDisplayMode(.inline)
    }

    private var aboutSection: some View {
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "—"
        let localBuild = Bundle.main.object(forInfoDictionaryKey: "RivuletLocalBuild") as? String
        let release = localBuild.flatMap { $0.isEmpty ? nil : "\(version) (\($0))" } ?? version
        let running = model.store.info?.build
        return Section("关于") {
            LabeledContent("Rivulet", value: release)
            LabeledContent("内核", value: model.kernelVersion)
            if let running, !running.isEmpty, running != model.kernelVersion {
                LabeledContent("运行中的内核", value: running)
            }
            LabeledContent("许可证", value: "GPL-3.0-or-later")
            NavigationLink(TextTable.text(.message, "open_source_licenses")) { licensePage }
            Button {
                copy(["Rivulet \(release)", "内核 \(running ?? model.kernelVersion)"])
                copied = true
            } label: {
                HStack {
                    Text("拷贝版本信息")
                    Spacer()
                    Image(systemName: copied ? "checkmark" : "doc.on.doc").foregroundStyle(copied ? Theme.ok : Theme.accentText)
                }
            }
            .task(id: copied) {
                if copied {
                    try? await Task.sleep(for: .seconds(1.4))
                    if !Task.isCancelled { copied = false }
                }
            }
            .id(Self.about)
            if !model.sample { Button("开始使用 Rivulet") { model.openGuide() } }
        }
    }

    private static let about = "about"

    /// The app's folder in Files, or a file in it.
    static func filesURL(_ name: String = ".") -> URL {
        let url = name == "." ? AppModel.receivedFiles : AppModel.receivedFiles.appending(path: name)
        return URL(string: "shareddocuments://" + url.path(percentEncoded: true)) ?? url
    }
}

/// The switches of the notifications the extension and the app post on this phone, and
/// whether the system lets them through.
@MainActor @Observable
private final class NotificationSwitches {
    /// The Mac's capture and disconnect have no counterpart here.
    static let needsYou: [NotificationTopic] = NotificationTopic.needsYou.filter { $0 != .capture }
    static let superseded = "notifySuperseded"

    private var values: [String: Bool]
    private(set) var permission: UNAuthorizationStatus?

    init() {
        let topics = Self.needsYou + [.tellsWhy, .devices, .taildrop]
        values = Dictionary(uniqueKeysWithValues: topics.map { ($0.defaultsKey, SharedDefaults.notify($0.defaultsKey, default: $0.onByDefault)) })
        values[Self.superseded] = SharedDefaults.notify(Self.superseded)
    }

    var count: Int { values.values.count { $0 } }

    subscript(key: String) -> Bool { values[key] ?? false }

    func set(_ key: String, _ on: Bool) {
        values[key] = on
        SharedDefaults.setNotify(key, on)
        if on {
            Task {
                _ = try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound])
                await refresh()
            }
        }
        if !on, key == NotificationTopic.subscriptions.defaultsKey {
            Task { await SubscriptionReminders.cancel(SystemNotificationCenter(), SharedDefaults.store) }
        }
    }

    func refresh() async {
        permission = await UNUserNotificationCenter.current().notificationSettings().authorizationStatus
    }
}

/// What is announced, by the kernel's levels: what needs the user by kind, what tells why
/// under one switch, off until turned on, then the messages.
private struct NotificationSettings: View {
    let model: AppModel
    let switches: NotificationSwitches
    @Environment(\.openURL) private var openURL
    @Environment(\.scenePhase) private var phase

    var body: some View {
        WorkspaceForm {
            if let permission = switches.permission, permission != .notDetermined {
                Section {
                    Button {
                        if let url = URL(string: UIApplication.openNotificationSettingsURLString) { openURL(url) }
                    } label: {
                        HStack {
                            NotificationPermissionLabel(status: permission)
                            Spacer()
                            Image(systemName: "arrow.up.forward").font(.footnote).foregroundStyle(Theme.t4)
                        }
                        .contentShape(Rectangle())
                    }
                    .tint(.primary)
                    .accessibilityHint("打开系统设置")
                }
            }
            Section(TextTable.text(.level, "needs_you")) {
                ForEach(NotificationSwitches.needsYou, id: \.self, content: row)
            }
            Section { row(.tellsWhy) }
            Section("应用消息") {
                row(.devices)
                row(.taildrop)
                toggle(NotificationSwitches.superseded, TextTable.text(.message, "vpn_revoked"), glyph: NotificationTopic.disconnect.glyph)
            }
        }
        .workspacePage()
        .navigationTitle("通知")
        .navigationBarTitleDisplayMode(.inline)
        .task(id: phase) { if phase == .active { await switches.refresh() } }
    }

    private func row(_ topic: NotificationTopic) -> some View {
        toggle(topic.defaultsKey, topic.title, glyph: topic.glyph)
    }

    private func toggle(_ key: String, _ title: String, glyph: Glyph) -> some View {
        Toggle(isOn: Binding(
            get: { switches[key] }, set: { switches.set(key, $0) })
        ) {
            Label { Text(title) } icon: { GlyphView(glyph).foregroundStyle(Theme.t2) }
        }
    }
}

extension View {
    /// Asking before a configuration another app opened is taken in, and why one was not. `active` says whether this view presents them.
    func importAlerts(model: AppModel, active: Bool) -> some View {
        modifier(ImportAlerts(model: model, active: active))
    }
}

private struct ImportAlerts: ViewModifier {
    @Bindable var model: AppModel
    let active: Bool

    func body(content: Content) -> some View {
        content
            .alert(
                "导入配置文件",
                isPresented: Binding(
                    get: { active && model.pendingImport != nil },
                    set: { if !$0 { model.pendingImport = nil } }),
                presenting: model.pendingImport
            ) { url in
                Button("导入") {
                    model.pendingImport = nil
                    model.importConfig(url)
                }
                Button("取消", role: .cancel) { model.discardOpened(url) }
            } message: { url in
                Text("把 \(url.lastPathComponent) 存成一份新的配置并使用它？")
            }
            .alert(
                "没有导入",
                isPresented: Binding(
                    get: { active && model.importResult != nil },
                    set: { if !$0 { model.importResult = nil } }),
                presenting: model.importResult
            ) { _ in
                Button("好") {}
            } message: { result in
                Text(Self.message(result))
            }
    }

    static func message(_ result: ConfigFile.Result) -> String {
        guard case .invalid(let name, let reason) = result else { return "" }
        return "\(name) 用不了，现在的配置没有变：\n\n\(reason)"
    }
}
