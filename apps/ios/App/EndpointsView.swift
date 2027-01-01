import AVFoundation
import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI
import UniformTypeIdentifiers
import UserNotifications

// The endpoints as objects, as on Android: a row each in 更多's 网络 group, one page per
// type with the Mac's card, peers and details, and the form behind the gear.

// MARK: - 更多

/// 更多's 网络 group: what each endpoint is and its name, with its state in a few words, waiting
/// ones orange and errors red; adding one last. Without endpoints only that stays, untitled.
struct EndpointRows: View {
    let app: AppModel

    var body: some View {
        let store = app.store
        let endpoints = store.endpoints
        Section {
            ForEach(endpoints) { e in
                Button { app.open(endpoint: e.name) } label: {
                    HStack {
                        LabeledContent {
                            if let (text, tone) = state(e) {
                                Text(text).foregroundStyle(tone).monospacedDigit().lineLimit(1)
                            }
                        } label: {
                            Label {
                                let words = EndpointKind.words(e.type, name: e.name)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(words.title)
                                    if let name = words.name { Text(name).font(.caption).foregroundStyle(.secondary) }
                                }
                                .lineLimit(1)
                            } icon: {
                                GlyphView(EndpointKind.page(e.type)?.glyph ?? AppObject.endpoint.glyph)
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.tertiary)
                    }
                    .contentShape(Rectangle())
                }
                .tint(.primary)
            }
            AddEndpointMenu(app: app)
        } header: {
            if !endpoints.isEmpty { Text(TextTable.text(.objectKind, "network")) }
        }
    }

    /// `3 台在线`, or what it waits for (orange) or how it fails (red).
    private func state(_ e: ConfigSummary.Component) -> (String, Color)? {
        let store = app.store
        switch e.type {
        case EndpointKind.tailscale:
            // What was last known of it is not how it is while nothing runs.
            if app.offline { return nil }
            guard let s = store.tailscale.first(where: { $0.name == e.name }) else { return nil }
            if s.error != nil { return (phoneText("Error"), Theme.danger) }
            switch s.state {
            case .needsLogin: return (TextTable.text(.word, "tailscale_state.needs_login"), Theme.reject)
            case .needsApproval: return (TextTable.text(.word, "tailscale_state.needs_approval"), Theme.reject)
            case .starting: return (phoneText("Connecting"), .secondary)
            case .running: return (phoneText("\(s.onlinePeers) online"), .secondary)
            case .unknown: return nil
            }
        case EndpointKind.wireguard:
            let wg = WireGuardView(component: e, device: store.device?.settings ?? .null, runtime: store.runtime, stats: nil)
            if !wg.works { return (phoneText("Inactive"), Theme.reject) }
            if app.offline { return nil }
            if wg.error != nil { return (phoneText("Error"), Theme.danger) }
            return wg.onlinePeers.map { (phoneText("Online: \($0)"), .secondary) }
        default:
            return nil
        }
    }
}

/// Tailscale opens its short page, the others their form.
private struct AddEndpointMenu: View {
    let app: AppModel

    var body: some View {
        Menu {
            ForEach(EndpointAddition.allCases, id: \.self) { addition in
                if addition == .tailscaleOwnServer { Divider() }
                Button(addition.title) { add(addition) }
            }
        } label: {
            Label(TextTable.text(.message, "endpoint_add"), systemImage: "plus")
                .frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
        }
        .disabled(app.store.catalog.isEmpty)
    }

    private func add(_ addition: EndpointAddition) {
        // Nothing to add it to: the page that says so and brings one in.
        if app.offline, !app.hasConfig { return app.open(.config) }
        app.window.add(addition)
    }
}

// MARK: - Tailscale

/// A Tailscale endpoint's page: the Mac's card, then the devices with the system's search
/// and a filter menu; a device opens its details. Files go to a device from the system's
/// picker: its row's swipe, its menu or its details.
struct TailscaleEndpointPage: View {
    let app: AppModel
    /// The device files are being picked for.
    @State private var sendingTo: TailscalePeer?
    @Environment(\.openURL) private var openURL

    var body: some View {
        @Bindable var model = app.window.tailscalePage
        let store = app.store
        List {
            Section {
                TailscaleCard(model: model, gear: false, start: start)
            }
            .listRowInsets(EdgeInsets())
            .listRowBackground(Color.clear)
            if hasDevices, let ts = model.status {
                devices(ts, model: model)
            }
        }
        .workspacePage()
        .navigationTitle(model.shownName ?? "Tailscale")
        .navigationSubtitle(model.shownName.flatMap(app.origin(ofEndpoint:)) ?? "")
        .navigationBarTitleDisplayMode(.inline)
        .pageSearch($model.search, prompt: phoneText("Name, address or tag"), pushed: true, when: hasDevices)
        .toolbar {
            ToolbarItemGroup(placement: .primaryAction) {
                if hasDevices { PeerFilter(filter: $model.filter) }
                if store.endpoints.contains(where: { $0.name == model.shownName }) {
                    Button(phoneText("Settings"), systemImage: "gearshape") { model.editing = true }
                }
            }
        }
        .navigationDestination(item: $model.selection) { id in
            if let ts = model.status, let p = ts.peers.first(where: { $0.id == id }) {
                PeerDetail(model: model, status: ts, peer: p) { sendingTo = $0 }
                    .workspacePage()
                    .navigationTitle(shortTailnetName(p.name, suffix: ts.magicDnsSuffix))
                    .navigationBarTitleDisplayMode(.inline)
            }
        }
        .sheet(isPresented: $model.editing) {
            if let name = model.shownName { EndpointFormPage(editor: EndpointEditor(store: store, endpoint: name), removed: { app.closePage() }) }
        }
        .fileImporter(
            isPresented: Binding(get: { sendingTo != nil }, set: { if !$0 { sendingTo = nil } }),
            allowedContentTypes: [.item], allowsMultipleSelection: true
        ) { result in
            if case .success(let urls) = result, let peer = sendingTo, let tag = model.status?.name {
                store.sendFiles(urls, to: peer, endpoint: tag)
            }
            sendingTo = nil
        }
        // A new endpoint's login: asked for, then its page opened in the browser.
        .onChange(of: store.tailscale, initial: true) {
            if let url = model.continueLogin() { openURL(url) }
        }
        // Latencies and traffic counters change without events: read them again while shown.
        .task(id: store.status.isOpen) {
            guard store.status.isOpen else { return }
            await store.refreshTailscale()
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(3))
                if Task.isCancelled { break }
                await store.refreshTailscale()
            }
        }
        .task(id: model.status != nil) {
            // Received files are announced with a notification (SettingsView): asked here,
            // where Taildrop is, the first time there is an endpoint.
            guard model.status != nil, !app.sample, SharedDefaults.notifyTaildrop,
                await UNUserNotificationCenter.current().notificationSettings().authorizationStatus == .notDetermined
            else { return }
            _ = try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound])
        }
        .task(id: model.status?.peers.count) { openForScreenshot(model) }
    }

    /// Starts the VPN from the card, while it is off.
    private var start: (() -> Void)? { app.offline ? { app.toggle() } : nil }

    /// Whether the devices show: before a login there are none to search or filter.
    private var hasDevices: Bool {
        guard !app.offline, let ts = app.window.tailscalePage.status else { return false }
        return ts.state == .running || !ts.peers.isEmpty
    }

    private func devices(_ ts: TailscaleStatus, model: TailscaleModel) -> some View {
        let store = app.store
        let shown = model.shown
        return Section {
            ForEach(shown) { p in
                Button { model.selection = p.id } label: {
                    PeerLine(store: store, status: ts, peer: p)
                }
                .tint(.primary)
                .swipeActions(edge: .trailing) {
                    if p.taildropTarget == true {
                        Button(phoneText("Send file"), systemImage: "paperplane") { sendingTo = p }
                            .tint(Theme.accent)
                    }
                }
                .contextMenu { menu(p, ts: ts, model: model) }
            }
            if shown.isEmpty {
                Text(ts.peers.isEmpty ? phoneText("No devices yet") : phoneText("No matching devices")).foregroundStyle(.secondary)
            }
        } header: {
            Text(model.narrowed ? phoneText("Devices: \(shown.count) / \(ts.peers.count)") : phoneText("\(ts.peers.count) devices"))
        }
        .listRowBackground(WorkspaceRow())
    }

    @ViewBuilder
    private func menu(_ p: TailscalePeer, ts: TailscaleStatus, model: TailscaleModel) -> some View {
        let store = app.store
        if p.taildropTarget == true {
            Button(phoneText("Send file…"), systemImage: "paperplane") { sendingTo = p }
            if let t = store.transfer(to: p, endpoint: ts.name), t.state == .sending {
                Button(phoneText("Cancel sending \(t.name)"), systemImage: "xmark") { store.cancelTransfer(t) }
            }
        }
        if p.exitNode && p.exitNodeInUse != true {
            Button(phoneText("Use as exit node"), systemImage: "arrow.up.forward.circle") { store.useExitNode(p, in: ts) }
        }
        if store.pingResult(p, endpoint: ts.name)?.state == .running {
            Button(phoneText("Stop probing"), systemImage: "stop.circle") { store.stopPing(p, endpoint: ts.name) }
        } else {
            Button(phoneText("Probe path"), systemImage: "dot.radiowaves.left.and.right") {
                model.selection = p.id
                store.ping(p, endpoint: ts.name)
            }
            .disabled(!store.status.isOpen || ts.state != .running)
        }
        Button(phoneText("Copy address"), systemImage: "doc.on.doc") { copy(p.addresses) }
        Button(phoneText("Copy device name"), systemImage: "doc.on.doc") { copy([p.name]) }
    }

    /// `-openPeer <number>` for screenshots (Debug builds only).
    private func openForScreenshot(_ model: TailscaleModel) {
        guard model.selection == nil, let n = Screenshot.openPeer else { return }
        let shown = model.shown
        if shown.indices.contains(n - 1) { model.selection = shown[n - 1].id }
    }
}

/// 只看在线, exit nodes and devices taking files, in one menu; filled while one is on.
private struct PeerFilter: View {
    @Binding var filter: TailscaleFilter

    var body: some View {
        Menu {
            Toggle(phoneText("Online only"), isOn: $filter.online)
            Divider()
            Toggle(phoneText("Can act as exit node"), isOn: $filter.exit)
            Toggle(phoneText("Can receive files"), isOn: $filter.files)
        } label: {
            Label(filter.summary ?? phoneText("Filter"), systemImage: filter.isEmpty
                ? "line.3.horizontal.decrease.circle" : "line.3.horizontal.decrease.circle.fill")
        }
    }
}

// MARK: - WireGuard

/// A WireGuard endpoint's page: the Mac's card, then the peers; a peer opens its details.
struct WireGuardEndpointPage: View {
    let app: AppModel

    var body: some View {
        @Bindable var model = app.window.wireguardPage
        let store = app.store
        Group {
            if let wg = model.view(stats: app.window.stats) {
                List {
                    Section {
                        WireGuardCard(model: model, wg: wg, gear: false)
                    }
                    .listRowInsets(EdgeInsets())
                    .listRowBackground(Color.clear)
                    Section {
                        ForEach(wg.peers) { p in
                            Button { model.selection = p.id } label: { WireGuardPeerLine(peer: p) }
                                .tint(.primary)
                                .contextMenu {
                                    Button(phoneText("Copy public key"), systemImage: "doc.on.doc") { copy([p.publicKey]) }
                                    if let e = p.endpoint { Button(phoneText("Copy endpoint"), systemImage: "doc.on.doc") { copy([e]) } }
                                }
                        }
                        if wg.peers.isEmpty { Text(phoneText("No peers yet")).foregroundStyle(.secondary) }
                    } header: {
                        Text(phoneText("\(wg.peers.count) peers"))
                    }
                    .listRowBackground(WorkspaceRow())
                }
                .workspacePage()
                .navigationTitle(wg.name)
                .navigationSubtitle(app.origin(ofEndpoint: wg.name) ?? "")
                .toolbar {
                    ToolbarItem(placement: .primaryAction) {
                        Button(phoneText("Settings"), systemImage: "gearshape") { model.editing = true }
                    }
                }
                .navigationDestination(item: $model.selection) { id in
                    if let p = wg.peers.first(where: { $0.id == id }) {
                        WireGuardPeerDetail(model: model, peer: p)
                            .workspacePage()
                            .navigationTitle(WireGuardKey.short(p.publicKey))
                            .navigationBarTitleDisplayMode(.inline)
                    }
                }
                .task(id: wg.peers.count) {
                    // `-openPeer <number>` for screenshots (Debug builds only).
                    if model.selection == nil, let n = Screenshot.openPeer, wg.peers.indices.contains(n - 1) {
                        model.selection = wg.peers[n - 1].id
                    }
                }
            } else if !store.configurationRead {
                LateProgress().navigationTitle("WireGuard")
            } else {
                ContentUnavailableView(phoneText("No WireGuard endpoint"), object: .wireguard)
                    .navigationTitle("WireGuard")
            }
        }
        .navigationBarTitleDisplayMode(.inline)
        .sheet(isPresented: $model.editing) {
            if let name = model.component?.name { EndpointFormPage(editor: EndpointEditor(store: store, endpoint: name), removed: { app.closePage() }) }
        }
        // Handshakes and traffic counters change without events: read them again while shown.
        .task(id: store.status.isOpen) {
            guard store.status.isOpen else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(3))
                if Task.isCancelled { break }
                await model.refresh()
            }
        }
    }
}

// MARK: - Form

/// An endpoint's form as a page of its own: every parameter (`EndpointFields`), saved where
/// each is kept. A new WireGuard endpoint can be filled from a wg-quick file; Tailscale's
/// received files say where they go.
struct EndpointFormPage: View {
    @State private var editor: EndpointEditor
    var done: (String) -> Void = { _ in }
    /// The endpoint is gone from the configuration.
    var removed: () -> Void = {}
    @State private var importing = false
    @State private var scanning = false
    /// The check before removing is under way; then what it says is asked about.
    @State private var checking = false
    @State private var removing = false
    /// Whether the draft changed here: a new endpoint's missing fields are not reported
    /// before anything is typed.
    @State private var touched = false
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL

    init(editor: EndpointEditor, done: @escaping (String) -> Void = { _ in }, removed: @escaping () -> Void = {}) {
        _editor = State(initialValue: editor)
        self.done = done
        self.removed = removed
    }

    var body: some View {
        NavigationStack {
            WorkspaceForm {
                if editor.isNew && EndpointKind.importsConf(editor.draft.type) {
                    source
                }
                status
                EndpointFields(editor: editor) {
                    if EndpointKind.receivesFiles(editor.draft.type), !editor.isNew {
                        Section(phoneText("Received files")) {
                            LabeledContent(phoneText("Saved to"), value: phoneText("Files › On My \(UIDevice.current.model) › Rivulet"))
                            Button(phoneText("Show in Files")) { openURL(SettingsView.filesURL()) }
                        }
                    }
                }
                // Below the fields: a line appearing above them would move the one typed in.
                if touched, editor.changed, let problem = editor.problem {
                    Section {
                        Text(problem).foregroundStyle(.secondary).font(.footnote)
                    }
                }
                if let removal = editor.removal { removalRow(removal) }
            }
            .onChange(of: editor.draft) { touched = true }
            .disabled(editor.busy || checking || editor.removal?.saving == true)
            .interactiveDismissDisabled(editor.busy || touched && editor.changed)
            .workspacePage()
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button(phoneText("Cancel")) { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    if editor.busy {
                        ProgressView()
                    } else {
                        Button(editor.isNew ? phoneText("Add") : phoneText("Save")) {
                            editor.save { name in
                                dismiss()
                                done(name)
                            }
                        }
                        .disabled(!editor.changed || editor.problem != nil)
                    }
                }
            }
            .fileImporter(isPresented: $importing, allowedContentTypes: [UTType(filenameExtension: "conf") ?? .data, .plainText]) { result in
                if case .success(let url) = result { load(url) }
            }
        }
    }

    /// What fills the form: a wg-quick file, its text, or its code.
    private var source: some View {
        Section {
            if scanning {
                CodeScanner(sample: SampleKernel.wireGuardConf) { text in
                    scanning = false
                    editor.load(text: text)
                } failed: {
                    scanning = false
                    editor.error = phoneText("Camera unavailable")
                }
                .aspectRatio(1, contentMode: .fit)
                .clipShape(RoundedRectangle(cornerRadius: 12))
                .listRowInsets(EdgeInsets(top: 12, leading: 12, bottom: 12, trailing: 12))
            }
            Button(phoneText("Choose a .conf file…"), systemImage: "doc.badge.plus") { importing = true }
            Button(scanning ? phoneText("Stop scanning") : phoneText("Scan QR code"), systemImage: "qrcode.viewfinder") {
                if scanning { scanning = false } else {
                    Task {
                        scanning = if Screenshot.camera != nil { true } else { await AVCaptureDevice.requestAccess(for: .video) }
                        if !scanning { editor.error = phoneText("Camera access denied") }
                    }
                }
            }
            // The system's: reading the pasteboard any other way asks each time.
            PasteButton(payloadType: String.self) { texts in
                guard let text = texts.first else { return }
                Task { @MainActor in editor.load(text: text) }
            }
            .labelStyle(.titleAndIcon).buttonBorderShape(.capsule).tint(Theme.accent)
        }
    }

    /// Asked about once the kernel has said what the removal touches, or what is in its way.
    private func removalRow(_ removal: EndpointRemoval) -> some View {
        Section {
            Button(role: .destructive) {
                checking = true
                Task {
                    await removal.prepare()
                    checking = false
                    removing = true
                }
            } label: {
                HStack {
                    Text(phoneText("Delete endpoint…"))
                    Spacer()
                    if checking || removal.saving { ProgressView() }
                }
            }
            .confirmationDialog(removal.question, isPresented: $removing, titleVisibility: .visible) {
                RemovalButtons(removal: removal) {
                    dismiss()
                    removed()
                } refused: {
                    removing = true
                }
            } message: {
                RemovalWords(removal: removal)
            }
        }
    }

    private var title: String {
        editor.isNew ? phoneText("Add \(editor.store.catalog.label(editor.draft.type))") : editor.draft.name
    }

    /// What saving failed with and what a wg-quick file left out.
    @ViewBuilder private var status: some View {
        if editor.error != nil || !editor.ignored.isEmpty {
            Section {
                if let e = editor.error {
                    Label(e, systemImage: "exclamationmark.triangle").foregroundStyle(Theme.danger)
                }
                if !editor.ignored.isEmpty {
                    Text(phoneText("Not imported: ") + editor.ignored.joined(separator: PhoneLanguage.listSeparator)).foregroundStyle(.secondary)
                }
            }
            .font(.footnote)
        }
    }

    private func load(_ url: URL) {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        do {
            editor.load(text: try String(contentsOf: url, encoding: .utf8), file: url.lastPathComponent)
        } catch {
            editor.error = phoneText("Can’t read \(url.lastPathComponent)")
        }
    }
}

// MARK: - Local proxy

/// The local proxy, the way into this phone's VPN for other apps on it: a sheet from
/// 更多, its switch first and the port while on.
struct LocalProxySheet: View {
    let store: KernelStore
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            WorkspaceForm {
                LocalProxySections(store: store)
            }
            .portForm(store: store, listener: .proxy)
            .workspacePage()
            .navigationTitle(phoneText("Local proxy"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button(phoneText("Done")) { dismiss() } }
            }
        }
        .presentationDetents([.medium])
    }
}

// MARK: - Removing one

private extension EndpointRemoval {
    var question: String { TextTable.text(.message, "endpoint_remove", ["type": EndpointKind.title(type), "endpoint": name]) }
}

/// The answers to whether it goes, or the one to what is in its way.
private struct RemovalButtons: View {
    let removal: EndpointRemoval
    var kept: () -> Void = {}
    let removed: () -> Void
    let refused: () -> Void

    var body: some View {
        if removal.error == nil {
            Button(phoneText("Delete endpoint"), role: .destructive) {
                Task { if await removal.remove() { removed() } else { refused() } }
            }
            Button(phoneText("Cancel"), role: .cancel, action: kept)
        } else {
            Button(phoneText("OK"), role: .cancel, action: kept)
        }
    }
}

private struct RemovalWords: View {
    let removal: EndpointRemoval

    var body: some View {
        if let error = removal.error {
            Text(error)
        } else {
            let flows = removal.affectedFlows.map { $0 > 0 ? phoneText("\($0) related connections will stay open.") : "" } ?? ""
            let kept = removal.type == EndpointKind.tailscale
                ? phoneText("You’ll stay signed in to Tailscale on this device.")
                : phoneText("The WireGuard key will stay on this device.")
            Text(flows.isEmpty ? kept : flows + "\n" + kept)
        }
    }
}

/// Asks about the endpoint a notice offers to remove (``WindowModel/removing``), over any page.
struct NoticedRemoval: ViewModifier {
    let app: AppModel
    @State private var asks = false

    func body(content: Content) -> some View {
        let window = app.window
        content
            .task(id: window.removing.map(ObjectIdentifier.init)) {
                guard let removal = window.removing else { return }
                await removal.prepare()
                asks = !Task.isCancelled
            }
            .alert(window.removing?.question ?? "", isPresented: $asks, presenting: window.removing) { removal in
                RemovalButtons(removal: removal) {
                    window.removing = nil
                } removed: {
                    window.removing = nil
                    app.refreshConfig()
                    // Its own page goes with it.
                    if window.page == EndpointKind.page(removal.type) { app.closePage() }
                } refused: {
                    asks = true
                }
            } message: { RemovalWords(removal: $0) }
    }
}
