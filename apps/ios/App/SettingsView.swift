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
    @AppStorage(PhoneLanguage.key, store: SharedDefaults.store) private var language = PhoneLanguage.system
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
                            else { Text(phoneText("Enabled: \(notifications.count)")).monospacedDigit() }
                        } label: { Text(phoneText("Notifications")) }
                    }
                }
                Section {
                    Picker(phoneText("Language"), selection: $language) {
                        ForEach(PhoneLanguage.allCases, id: \.self) { Text($0.title).tag($0) }
                    }
                    .accessibilityIdentifier("app-language")
                } footer: {
                    if language.resolved(Locale.preferredLanguages) != PhoneLanguage.current {
                        Text(phoneText("Restart Rivulet to apply the new language. Restart the VPN to update its notifications."))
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
        .navigationTitle(phoneText("Settings"))
        .navigationBarTitleDisplayMode(.inline)
        .navigationDestination(isPresented: $licenses) { licensePage }
        .navigationDestination(isPresented: $opened) { NotificationSettings(model: model, switches: notifications) }
        .task { await notifications.refresh() }
    }

    private var vpnSection: some View {
        Section {
            Toggle(phoneText("Stay connected"), isOn: $onDemand)
                .onChange(of: onDemand) { _, on in
                    SharedDefaults.onDemand = on
                    model.tunnel.onDemandChanged()
                }
            Picker(phoneText("Apple Push"), selection: $applePush) {
                ForEach(ApplePush.allCases) { Text($0.title).tag($0) }
            }
            .onChange(of: applePush) { _, choice in
                SharedDefaults.applePush = choice
                model.tunnel.applePushChanged()
            }
        } header: {
            HeaderWithTip(
                "VPN",
                tip: phoneText("VPN settings help"))
        }
    }

    /// How the pages' gradient looks, on this device.
    private var appearanceSection: some View {
        Section(phoneText("Appearance")) {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 8) { gradientColors }
                VStack(alignment: .leading, spacing: 6) { gradientColors }
            }
            let title = Text(phoneText("Intensity")).accessibilityHidden(true)
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 20) {
                    title.fixedSize()
                    WashStrength().frame(minWidth: 222)
                }
                VStack(alignment: .leading, spacing: 6) {
                    title
                    WashStrength()
                }
            }
        }
    }

    @ViewBuilder private var gradientColors: some View {
        Text(phoneText("Gradient")).accessibilityHidden(true).fixedSize()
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
        return Section(phoneText("About")) {
            LabeledContent("Rivulet", value: release)
            LabeledContent(phoneText("Kernel"), value: model.kernelVersion)
            if let running, !running.isEmpty, running != model.kernelVersion {
                LabeledContent(phoneText("Running kernel"), value: running)
            }
            LabeledContent(phoneText("License"), value: "GPL-3.0-or-later")
            NavigationLink(TextTable.text(.message, "open_source_licenses")) { licensePage }
            Button {
                copy(["Rivulet \(release)", phoneText("Kernel \(running ?? model.kernelVersion)")])
                copied = true
            } label: {
                HStack {
                    Text(phoneText("Copy version info"))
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
            Link(phoneText("User guide"), destination: PhoneLanguage.current.manual).id(Self.about)
            if !model.sample { Button(phoneText("Get started with Rivulet")) { model.openGuide() } }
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
                    .accessibilityHint(phoneText("Open system settings"))
                }
            }
            Section(TextTable.text(.level, "needs_you")) {
                ForEach(NotificationSwitches.needsYou, id: \.self, content: row)
            }
            Section { row(.tellsWhy) }
            Section(phoneText("App messages")) {
                row(.devices)
                row(.taildrop)
                toggle(NotificationSwitches.superseded, TextTable.text(.message, "vpn_revoked"), glyph: NotificationTopic.disconnect.glyph)
            }
        }
        .workspacePage()
        .navigationTitle(phoneText("Notifications"))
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
                phoneText("Import configuration file"),
                isPresented: Binding(
                    get: { active && model.pendingImport != nil },
                    set: { if !$0 { model.pendingImport = nil } }),
                presenting: model.pendingImport
            ) { url in
                Button(phoneText("Import")) {
                    model.pendingImport = nil
                    model.importConfig(url)
                }
                Button(phoneText("Cancel"), role: .cancel) { model.discardOpened(url) }
            } message: { url in
                Text(phoneText("Save \(url.lastPathComponent) as a new configuration and use it?"))
            }
            .alert(
                phoneText("Import failed"),
                isPresented: Binding(
                    get: { active && model.importResult != nil },
                    set: { if !$0 { model.importResult = nil } }),
                presenting: model.importResult
            ) { _ in
                Button(phoneText("OK")) {}
            } message: { result in
                Text(Self.message(result))
            }
    }

    static func message(_ result: ConfigFile.Result) -> String {
        guard case .invalid(let name, let reason) = result else { return "" }
        return phoneText("Can’t use \(name). Your current configuration is unchanged.\n\n\(reason)")
    }
}
