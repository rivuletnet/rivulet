import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI
@preconcurrency import UserNotifications

/// The first use: 导入配置, 连接网络, 开始使用, a page each (``Guide``).
struct FirstRunView: View {
    let app: AppModel
    @Bindable var guide: Guide

    var body: some View {
        NavigationStack(path: $guide.path) {
            ChooseStep(app: app, guide: guide)
                .navigationDestination(for: Guide.Step.self) { step in
                    switch step {
                    case .connect: ConnectStep(app: app, guide: guide)
                    case .ready: ReadyStep(app: app, guide: guide)
                    }
                }
        }
        .onChange(of: guide.source.preview != nil) { _, read in
            if read, guide.path.isEmpty { guide.path = [.connect] }
        }
        // A file another app opened with Rivulet.
        .onChange(of: app.pendingImport, initial: true) { _, file in
            guard let file, !app.hasConfig, !guide.connecting else { return }
            guide.path = []
            guide.source.cancel()
            guide.source.previewFile(file)
            app.discardOpened(file)
        }
        .overlay(alignment: .bottom) { SaidLayer(said: app.window.said).padding(.bottom, 60) }
        // Follows from the Control Center too.
        .onChange(of: guide.connected) { _, on in
            if on, guide.path == [.connect], !guide.connecting { guide.path = [.connect, .ready] }
        }
    }
}

private struct ChooseStep: View {
    let app: AppModel
    let guide: Guide

    var body: some View {
        let source = guide.source
        WorkspaceForm {
            StepTitle(phoneText("Where to start?"))
            ImportSource(model: source, sharing: app.window.sharing) { app.openPairing($0, follows: true) }
        }
        .receivesNearby(app.window.sharing)
        .scrollDismissesKeyboard(.interactively)
        .safeAreaInset(edge: .bottom, spacing: 0) {
            MainButton(
                title: phoneText("Continue"), working: source.busy ? phoneText("Reading…") : nil, enabled: source.canPreview, cancel: source.cancel, action: source.previewInput)
        }
        .guidePage(1) { app.leaveGuide(done: false) }
    }
}

private struct ConnectStep: View {
    let app: AppModel
    let guide: Guide
    /// The page keeps what it says while it slides away.
    @State private var read: FirstProfile?

    var body: some View {
        WorkspaceForm {
            StepTitle(phoneText("Connect to the network"))
            Section {
                if let read = guide.source.profile ?? read {
                    ReadCard(guide.source, read)
                } else if let info = app.configInfo {
                    ReadCard(
                        object: info.follows != nil ? .followedConfig : .config, name: info.name,
                        contents: info.follows.map { app.kind(follows: $0) })
                }
            }
            if let failure = guide.failure { Section { FailureLine(text: failure.message, detail: failure.detail) } }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            MainButton(
                title: guide.failure == nil ? phoneText("Start") : TextTable.text(.button, "retry_managed"), working: guide.connecting ? phoneText("Starting…") : nil,
                cancel: guide.cancel, action: guide.connect)
        }
        .guidePage(2) { app.leaveGuide(done: false) }
        // What is under way is given up first.
        .navigationBarBackButtonHidden(guide.connecting)
        .onAppear { read = guide.source.profile }
        .task { await app.devices.load() }
    }
}

private struct ReadyStep: View {
    let app: AppModel
    let guide: Guide
    @State private var choosing: GroupChoice?
    @State private var permission: UNAuthorizationStatus?
    @State private var onDemand = SharedDefaults.onDemand
    @AppStorage(NotificationPermission.offeredKey) private var offered = false
    @Environment(\.openURL) private var openURL
    @Environment(\.scenePhase) private var phase

    var body: some View {
        let store = app.store
        let groups = Array(store.groups.prefix(3))
        WorkspaceForm {
            StepTitle(phoneText("Connected"))
            if !groups.isEmpty {
                Section {
                    ForEach(groups, id: \.self) { group in
                        Button { choosing = GroupChoice(group: group) } label: { GroupRow(store: store, group: group) }.tint(.primary)
                    }
                }
            }
            Section(TextTable.text(.message, "guide_more")) {
                Button(action: notify) {
                    row(TextTable.text(.message, "notify_problems"), glyph: AppObject.notifications.glyph) {
                        switch permission {
                        case .denied: Text(phoneText("Open Settings")).foregroundStyle(Theme.accentText)
                        case .notDetermined, nil: EmptyView()
                        default: DoneMark()
                        }
                    }
                }
                .tint(.primary).disabled(permission == nil || allowed)
                Toggle(isOn: $onDemand) { Label(phoneText("Stay connected"), systemImage: "arrow.triangle.2.circlepath") }
                    .frame(minHeight: 32)
                    .onChange(of: onDemand) { _, on in
                        SharedDefaults.onDemand = on
                        app.tunnel.onDemandChanged()
                    }
                let status = store.tailscale.first
                Button { app.window.add(.tailscale) } label: {
                    row("Tailscale", glyph: AppObject.tailscale.glyph) {
                        if status?.state == .running {
                            DoneMark(label: Labels.tailscaleState(.running))
                        } else if let status {
                            Text(Labels.tailscaleState(status.state)).foregroundStyle(.secondary)
                        }
                    }
                }
                .tint(.primary)
                .disabled(status?.loggedIn == true || store.catalog.isEmpty)
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) { MainButton(title: phoneText("Go to Home"), action: finish) }
        .guidePage(3, later: nil)
        // It is done; the way back is the home page's.
        .navigationBarBackButtonHidden()
        .task(id: phase) { if phase == .active { permission = await NotificationPermission.status } }
        .task(id: groups) { if !groups.isEmpty { store.test(groups.map(store.node(of:))) } }
        .sheet(item: $choosing) { MemberSheet(store: store, group: $0.group) }
    }

    private var allowed: Bool { permission.map { $0 != .denied && $0 != .notDetermined } ?? false }

    private func row(_ title: String, glyph: Glyph, @ViewBuilder trailing: () -> some View) -> some View {
        HStack {
            Label(title, glyph: glyph)
            Spacer(minLength: 8)
            trailing()
        }
        .frame(minHeight: 32).contentShape(Rectangle())
    }

    private func notify() {
        offered = true
        if permission == .denied {
            if let url = URL(string: UIApplication.openNotificationSettingsURLString) { openURL(url) }
            return
        }
        Task {
            await NotificationPermission.askOnce()
            permission = await NotificationPermission.status
        }
    }

    /// Whoever saw the row and went on was asked.
    private func finish() {
        offered = true
        app.leaveGuide(done: true)
    }
}

private struct GroupChoice: Identifiable {
    let group: String
    var id: String { group }
}

private struct DoneMark: View {
    var label = phoneText("Enabled")

    var body: some View {
        Image(systemName: "checkmark.circle.fill").foregroundStyle(Theme.ok).accessibilityLabel(label)
    }
}

/// Where a group's traffic goes now, and whether that node answers.
private struct GroupRow: View {
    let store: KernelStore
    let group: String
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let node = store.node(of: group)
        let latency = NodeLatency(result: store.latency(node), testing: store.isTesting(node))
        let large = typeSize.isAccessibilitySize
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(group).font(.subheadline).foregroundStyle(.secondary)
                Text(store.outboundName(node)).nameLines(typeSize)
                if large, store.role(node) != .block { latency }
            }
            Spacer(minLength: 8)
            if !large, store.role(node) != .block { latency }
            Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.tertiary).accessibilityHidden(true)
        }
        .frame(minHeight: 40).contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }
}

/// The members of a group, to go another way.
private struct MemberSheet: View {
    let store: KernelStore
    let group: String

    var body: some View {
        let chosen = store.selected(group)
        let members = store.members(group)
        NavigationStack {
            List(members, id: \.self) { member in
                let on = member == chosen
                let node = store.node(of: member)
                Button { store.select(group, member) } label: {
                    HStack(spacing: 10) {
                        Text(store.outboundName(member)).lineLimit(1).truncationMode(.middle)
                        Spacer(minLength: 8)
                        if store.role(node) != .block { NodeLatency(result: store.latency(node), testing: store.isTesting(node)) }
                        Image(systemName: "checkmark").fontWeight(.semibold).foregroundStyle(Theme.accentText).opacity(on ? 1 : 0)
                            .accessibilityHidden(true)
                    }
                    .frame(minHeight: 32).contentShape(Rectangle())
                }
                .tint(.primary).disabled(!store.isManual(group))
                .accessibilityAddTraits(on ? .isSelected : [])
            }
            .navigationTitle(group)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Button(TextTable.text(.word, "group_switch_reason.probe"), systemImage: "speedometer") { store.test(members) }
                }
                SheetDone()
            }
        }
        .presentationDetents([.medium, .large])
    }
}

private struct StepTitle: View {
    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        Section {
        } header: {
            Text(text).font(.largeTitle.bold()).foregroundStyle(Theme.t1).textCase(nil)
                .listRowInsets(EdgeInsets(top: 4, leading: 4, bottom: 0, trailing: 4))
                .accessibilityAddTraits(.isHeader)
        }
    }
}

/// How far it is, in three short pieces.
private struct StepMarks: View {
    let step: Int

    var body: some View {
        HStack(spacing: 5) {
            ForEach(1...3, id: \.self) { i in
                Capsule().fill(i <= step ? Theme.accent : Theme.t4.opacity(0.35)).frame(width: 26, height: 4)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(phoneText("Step \(step) of 3"))
    }
}

private extension View {
    func guidePage(_ step: Int, later: (() -> Void)?) -> some View {
        workspacePage()
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .principal) { StepMarks(step: step) }
                if let later {
                    ToolbarItem(placement: .topBarTrailing) { Button(phoneText("Not now"), action: later) }
                }
            }
    }
}
