import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// The configuration page: this device's configurations, one a row, each with a page of its
/// own (``ProfilePage``); a single one shows its page at once. The same whether the VPN runs
/// or not. While it starts, stops to start again or reconnects, the page keeps what it has.
struct ConfigView: View {
    let app: AppModel

    var body: some View {
        Group {
            if !app.hasConfig, app.offline {
                OfflinePage(app: app, page: .config)
            } else if let model = app.window.keptConfig, !model.profiles.isEmpty || model.generation != nil {
                let profiles = model.profiles
                if profiles.count > 1 {
                    ProfileList(app: app, model: model, profiles: profiles)
                } else {
                    ProfilePage(app: app, model: model, name: profiles.first?.name ?? model.currentProfile, alone: true)
                }
            } else {
                List {
                    Section {
                        if let model = app.window.keptConfig, model.refreshFailed {
                            FailureLine(text: phoneText("Can’t read configuration"))
                            Button(TextTable.text(.button, "retry_managed")) { model.retryRefresh() }
                        } else {
                            ReadingRow()
                        }
                    }
                    .listRowBackground(WorkspaceRow())
                }
                .listStyle(.insetGrouped).workspacePage().navigationTitle(Page.config.title)
            }
        }
        .navigationBarTitleDisplayMode(.inline)
        .task { await app.devices.load() }
        .task { if Screenshot.value("import") == "YES", app.window.importer == nil { app.beginImport() } }
        // Other parts of the app tell of the one the VPN starts from.
        .onChange(of: app.window.keptConfig?.profiles) { app.refreshConfig() }
    }
}

/// What a configuration's menu asks for before it does it.
@MainActor @Observable
final class ProfileRequests {
    var naming: ProfileNaming?
    var deleting: String?
    var stopping: String?
    var sharing: ShareModel?
}

private struct AddMenu: View {
    let app: AppModel
    let model: ConfigModel

    var body: some View {
        Menu {
            Button(phoneText("Import…"), systemImage: "square.and.arrow.down") { app.beginImport() }
            Button(phoneText("Blank configuration…"), systemImage: "doc") { app.asking.naming = .blank }
            Button { app.openPairing(follows: true) } label: { Label(menu: TextTable.text(.message, "guide_follow") + "…", .followedConfig) }
        } label: {
            Label(phoneText("Add configuration"), systemImage: "plus").labelStyle(.iconOnly)
        }
        .disabled(model.works)
    }
}

/// What can be done with one of the configurations.
private struct ProfileActions: View {
    let app: AppModel
    let model: ConfigModel
    let profile: ProfileInfo

    var body: some View {
        let asking = app.asking
        Button(phoneText("Rename…"), systemImage: "pencil") { asking.naming = .rename(profile.name) }
        Button(phoneText("Duplicate…"), systemImage: "doc.on.doc") { asking.naming = .copy(profile.name) }
        if profile.follows != nil, !app.offline {
            Button(phoneText("Stop following…"), systemImage: "xmark") { asking.stopping = profile.name }
        }
        Divider()
        Button(role: .destructive) { asking.deleting = profile.name } label: {
            Label(phoneText("Delete…"), systemImage: "trash")
            if profile.current { Text(phoneText("Currently in use")) }
        }.disabled(profile.current)
    }
}

// MARK: - The list

private struct ProfileList: View {
    let app: AppModel
    let model: ConfigModel
    let profiles: [ProfileInfo]

    var body: some View {
        List {
            Section {
                ForEach(profiles, id: \.name) { profile in
                    // A link would slide the page in before what it holds is read.
                    Button { app.open(profile: profile.name) } label: {
                        HStack(spacing: 8) {
                            ProfileRow(app: app, model: model, profile: profile)
                            Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.tertiary).accessibilityHidden(true)
                        }
                    }
                    .tint(.primary)
                    .contextMenu {
                        if !profile.current { use(profile) }
                        ProfileActions(app: app, model: model, profile: profile)
                    }
                    .swipeActions(edge: .leading) {
                        if !profile.current { use(profile).tint(Theme.accent) }
                    }
                    .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                        if !profile.current {
                            Button(phoneText("Delete"), systemImage: "trash") { app.asking.deleting = profile.name }.tint(Theme.danger)
                        }
                        Button(phoneText("Rename"), systemImage: "pencil") { app.asking.naming = .rename(profile.name) }
                    }
                }
            }
            .listRowBackground(WorkspaceRow())
        }
        .listStyle(.insetGrouped)
        .workspacePage()
        .navigationTitle(Page.config.title)
        .toolbar { ToolbarItem(placement: .primaryAction) { AddMenu(app: app, model: model) } }
        .safeAreaInset(edge: .bottom, spacing: 0) { ProfileNotes(app: app, model: model) }
        .task(id: profiles) { await model.loadFailures() }
    }

    private func use(_ profile: ProfileInfo) -> some View {
        Button(phoneText("Use this configuration"), systemImage: "checkmark.circle") { model.switchProfile(profile.name) }
    }
}

/// One of the configurations: whose it is and how old, and what is wrong with it.
private struct ProfileRow: View {
    let app: AppModel
    let model: ConfigModel
    let profile: ProfileInfo
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        // The tap shows at once, and is taken back when it was refused.
        let on = model.switching.map { $0 == profile.name } ?? profile.current
        HStack(spacing: 12) {
            if !typeSize.isAccessibilitySize {
                GlyphView(ProfileWords.object(profile)).font(.title3).foregroundStyle(on ? Theme.accent : Theme.t3)
                    .frame(width: 28).accessibilityHidden(true)
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(profile.name).foregroundStyle(Theme.t1).nameLines(typeSize)
                TimelineView(.everyMinute) { time in
                    Text(ProfileWords.detail(profile, follow: model.store.follow, now: max(time.date, Date())) { app.kind(follows: $0) })
                        .font(.subheadline.monospacedDigit()).foregroundStyle(.secondary)
                }
                if let problem {
                    Label(problem, systemImage: "exclamationmark.triangle.fill").labelStyle(TightLabel())
                        .font(.footnote).foregroundStyle(Theme.reject).lineLimit(3)
                } else if let note = cachedDownload(lastFailure?.code, updated: profile.updatedAtMs, now: Date()) {
                    Text(note).font(.footnote).foregroundStyle(.secondary)
                }
            }
            Spacer(minLength: 8)
            Image(systemName: "checkmark").fontWeight(.semibold).foregroundStyle(Theme.accentText).opacity(on ? 1 : 0).accessibilityHidden(true)
        }
        .animation(.smooth(duration: 0.24), value: on)
        .padding(.vertical, 4)
        .accessibilityElement(children: .combine)
        .accessibilityValue(on ? phoneText("In use") : "")
        .accessibilityAddTraits(on ? .isSelected : [])
    }

    private var lastFailure: ManagedFailure? {
        profile.current ? model.store.managed?.failure : model.failures[profile.name]
    }

    private var problem: String? {
        if profile.current, let problem = app.problem(of: model) { return problem }
        if profile.updatedAtMs != nil && lastFailure?.code?.isDownloadRefusal == true { return nil }
        return lastFailure.map { ManagedText.failure($0, now: Date()) }
    }
}

/// An icon and its words close together, which a list would set apart.
private struct TightLabel: LabelStyle {
    func makeBody(configuration: Configuration) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 5) {
            configuration.icon
            configuration.title
        }
    }
}

extension AppModel {
    /// What keeps the configuration in use from being used as it is.
    func problem(of model: ConfigModel) -> String? {
        switch configCheck {
        case .invalid(let reason) where offline: return reason
        case .ok(vpn: false, _) where offline: return phoneText("This configuration can’t route traffic on this device.")
        default: break
        }
        if model.needsFile { return model.fileNotice }
        guard let follow = store.follow, !DeviceLinks.quiet(follow.state) else { return nil }
        return DeviceLinks.problem(follow)?.text
    }
}

/// What went wrong with the configurations, at the foot of their pages.
private struct ProfileNotes: View {
    let app: AppModel
    let model: ConfigModel

    var body: some View {
        Group {
            if let error = model.actionError ?? model.other?.actionError ?? (app.offline ? app.store.actionError : nil), model.requested == nil {
                PageCapsule(failed: error)
            }
        }
        .frame(maxWidth: .infinity)
    }
}

// MARK: - One of them

/// A configuration's own page, in use or not: where it comes from, what it holds and what
/// happened to it.
struct ProfilePage: View {
    let app: AppModel
    @Bindable var model: ConfigModel
    let name: String?
    /// There is no other, so no list was passed to get here.
    var alone = false
    /// What was last read of it, which stays while it is read again.
    @State private var kept = ProfileFacts()
    @State private var showAllHistory = false
    /// The version that was asked for is kept in view, until a hand moves the page.
    @State private var landing = false
    @State private var rollback: UInt64?
    @State private var handingBack = false
    @State private var dnsNotice: String?

    private var facts: ProfileFacts { ProfileFacts(model, name: name, inUse: inUse) ?? kept }
    private var profile: ProfileInfo? { model.profiles.first { $0.name == name } }
    private var inUse: Bool { name == nil || name == model.currentProfile }
    /// The button is there: to be used, or telling how it went.
    private var asks: Bool { profile != nil && (!inUse || model.switching == name || model.switched == name) }

    var body: some View {
        ScrollViewReader { page in
            List { Group { sections }.listRowBackground(WorkspaceRow()) }
                .listStyle(.insetGrouped)
                .task(id: model.historyFocus?.id) {
                    guard model.historyFocus != nil else { return }
                    showAllHistory = true
                    await Task.yield()
                    guard !Task.isCancelled else { return }
                    landing = true
                    land(page)
                }
                // The page is asked for its version while it is still being pushed, before it has the
                // room above the tab bar: what is near its end comes into place with that.
                .onScrollGeometryChange(for: [CGFloat].self) { [$0.contentSize.height, $0.contentInsets.bottom] } action: { _, _ in
                    if landing { land(page) }
                }
                .onScrollPhaseChange { _, phase in if phase == .interacting { landing = false } }
                .task {
                    // `-configScroll bottom` for screenshots.
                    guard Screenshot.atBottom("config") else { return }
                    try? await Task.sleep(for: .seconds(1))
                    page.scrollTo("changes", anchor: .bottom)
                }
        }
        .workspacePage()
        .navigationTitle(name ?? Page.config.title)
        .navigationSubtitle(subtitle)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if alone { ToolbarItem(placement: .primaryAction) { AddMenu(app: app, model: model) } }
            ToolbarItem(placement: .primaryAction) { menu }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            VStack(spacing: 0) {
                ProfileNotes(app: app, model: model)
                if let name, asks {
                    MainButton(
                        title: phoneText("Use this configuration"), working: model.switching == name ? phoneText("Switching") : nil, done: model.switched == name ? phoneText("In use") : nil,
                        enabled: !model.works
                    ) { model.switchProfile(name) }
                    .transition(.opacity)
                }
            }
            .animation(.smooth(duration: 0.24), value: asks)
        }
        .rollbackConfirmation($rollback, model: model)
        .handBackConfirmation($handingBack, store: store)
        .onChange(of: ProfileFacts(model, name: name, inUse: inUse), initial: true) { _, read in
            if let read { kept = read }
        }
        .task(id: Wanted(name: name, viewing: model.viewing, current: model.currentProfile, busy: model.switching != nil || model.requested != nil)) {
            // The model reads the one on show; while it is switched, the one in use.
            guard let name, profile != nil, model.switching == nil, model.requested == nil, (model.viewing ?? model.currentProfile) != name else { return }
            model.view(name)
        }
        .task(id: "\(inUse)-\(app.store.status.isOpen)-\(model.generation ?? 0)-\(app.checkRevision)") { await readNotice() }
    }

    private struct Wanted: Equatable {
        var name: String?
        var viewing: String?
        var current: String?
        var busy: Bool
    }

    private var subtitle: String {
        guard let profile else { return "" }
        let kind = profile.follows.map { app.kind(follows: $0) } ?? TextTable.text(.message, profile.source != nil ? "profile_provider" : "profile_own")
        return kind + " · " + (inUse ? phoneText("In use") : TextTable.text(.message, "profile_unused"))
    }

    /// The store that holds it as the kernel has it.
    private var store: KernelStore? { inUse ? model.store : model.other?.profile == name ? model.other : nil }

    private var menu: some View {
        Menu {
            if facts.managed != nil, let store {
                Button(TextTable.text(.message, "customize"), systemImage: "slider.horizontal.3") {
                    store.requestTakeover { app.refreshConfig(force: true) }
                }
                .disabled(store.managedBusy)
            } else if profile?.provider != nil, let store {
                Button { handingBack = true } label: { Label(menu: TextTable.text(.message, "follow_again"), .subscription) }
                    .disabled(store.managedBusy)
            }
            Button(phoneText("Source text"), systemImage: "curlybraces") { app.showsText = true }
                .disabled(!facts.read && (model.viewing != name || model.viewedSource == nil))
            // The page's own, not what was viewed before it.
            let given = model.given.flatMap { $0.name == name ? $0 : nil }
            Button(phoneText("Share…"), systemImage: "square.and.arrow.up") {
                app.asking.sharing = given.map { ShareModel($0, sharing: app.window.sharing) }
            }
            .disabled(given == nil)
            if let profile {
                Divider()
                ProfileActions(app: app, model: model, profile: profile)
            }
        } label: {
            Label(phoneText("More"), systemImage: "ellipsis").labelStyle(.iconOnly)
        }
        .disabled(model.works)
    }

    @ViewBuilder private var sections: some View {
        if let problem = inUse && !model.needsFile && app.store.follow == nil ? app.problem(of: model) : nil {
            Section {
                Label(problem, systemImage: "exclamationmark.triangle.fill").labelStyle(TightLabel())
                    .foregroundStyle(Theme.reject).textSelection(.enabled)
            }
        }
        if model.requested == name, model.failedRead, let name {
            failure(model.actionError) { model.view(name) }
        } else if !inUse, let reason = store?.unread {
            failure(reason) { model.readAgain() }
        } else if reading {
            Section { ReadingRow() }
        }
        if inUse, let follow = model.store.follow {
            FollowSection(store: model.store, status: follow, offline: app.offline, open: app.window.open(addition:)) { app.asking.stopping = follow.name }
        } else if let source = profile?.follows {
            Section { LabeledContent(phoneText("Source"), value: DeviceLinks.source(source, as: name ?? "")) } header: {
                Label(phoneText("Following"), object: .followedConfig)
            }
        }
        if let source = profile?.source {
            ManagedSection(store: store, source: source, status: facts.managed)
        } else if let store, facts.read, model.store.follow == nil || !inUse, SourcesCard.shows(facts.config, managed: facts.managed) {
            Section {
                SourcesCard(store: store, generation: inUse ? model.generation : store.configurationGeneration, profile: profile) {
                    app.open($0, of: inUse ? nil : name)
                }
                .id(name).padding(.vertical, 4)
            }
        }
        if inUse, let dnsNotice {
            Section(phoneText("Inactive on this device")) { Text(dnsNotice).textSelection(.enabled) }
        }
        if inUse, model.needsFile {
            Section { FileRecovery(model: model) }
        }
        if facts.read {
            Section(phoneText("Contents")) {
                ConfigContentsGrid(model: model, config: facts.config, inUse: inUse, pages: true) {
                    app.open($0, of: inUse ? nil : name)
                } showText: { app.showsText = true }
            }
        }
        if inUse, model.switching == nil {
            if !model.overlays.isEmpty {
                Section(TextTable.text(.word, "state_store.overlays")) {
                    ForEach(model.overlays, id: \.id) { o in
                        OverlayRow(overlay: o, store: model.store) { model.revoke(o) }
                    }
                }
            }
        }
        history
    }

    private func land(_ page: ScrollViewProxy) {
        page.scrollTo(model.focusedHistory.map { String($0.generation) } ?? "changes", anchor: .center)
    }

    /// Nothing of it is known yet, and it is being asked for.
    private var reading: Bool { !facts.read && (!inUse || model.generation == nil && !model.refreshFailed) }

    private func failure(_ reason: String?, again: @escaping () -> Void) -> some View {
        Section {
            VStack(alignment: .leading, spacing: 4) {
                Text(phoneText("Can’t read this configuration")).foregroundStyle(Theme.danger)
                if let reason { Text(reason).font(.subheadline).foregroundStyle(.secondary).textSelection(.enabled) }
            }
            Button(TextTable.text(.button, "retry_managed"), action: again)
        }
    }

    @ViewBuilder private var history: some View {
        let versions = facts.versions
        let list = model.historyFocus == nil ? ConfigText.history(versions.entries, current: versions.current) : model.historyRows
        if !list.isEmpty {
            Section(phoneText("Version history")) {
                ForEach(list.prefix(model.historyLimit(expanded: showAllHistory)), id: \.generation) { h in
                    let file = versions.entries.contains(h)
                    let current = file && h.generation == versions.current, returns = file && !current && versions.returns
                    HistoryRow(entry: h, current: current, store: model.store) { rollback = h.generation }
                        .listRowBackground(WorkspaceRow().overlay { if model.focusedHistory?.generation == h.generation { Color.accentColor.opacity(0.16) } })
                        .id(model.focusedHistory == nil && h.generation == list.prefix(4).last?.generation ? "changes" : "\(h.generation)")
                        .swipeActions {
                            if returns { Button(phoneText("Revert")) { rollback = h.generation }.tint(Theme.accent) }
                        }
                        .contextMenu {
                            if returns {
                                Button(phoneText("Revert to this version"), systemImage: "arrow.uturn.backward") { rollback = h.generation }
                            }
                        }
                }
                if list.count > 4 {
                    Button(showAllHistory ? phoneText("Collapse") : phoneText("Show all (\(min(list.count, 30)))")) { showAllHistory.toggle() }
                }
            }
        }
    }

    private func readNotice() async {
        guard inUse, app.store.status.isOpen, !app.sample else { dnsNotice = nil; return }
        guard let report = try? await app.store.connection.call(Methods.configFacts), !Task.isCancelled else { return }
        let affected = report.facts.compactMap { fact -> (String, Reason)? in
            guard case .unavailable(let reason) = fact.status, reason.code == .dnsSystemResolverUnavailable else { return nil }
            return (fact.key, reason)
        }
        dnsNotice = affected.first.map { (_, reason) in
            let text = ReasonText.text(reason.code, reason.params, message: reason.code.rawValue)
            return "\(text) [\(reason.code.rawValue)] · \(affected.map { $0.0 }.joined(separator: PhoneLanguage.listSeparator))"
        }
    }
}

/// In the place of what is being read. Most of it is there at once, and nothing blinks then.
private struct ReadingRow: View {
    @State private var late = false

    var body: some View {
        HStack(spacing: 10) {
            ProgressView()
            Text(phoneText("Reading…")).foregroundStyle(.secondary)
        }
        .opacity(late ? 1 : 0)
        .task {
            try? await Task.sleep(for: .milliseconds(300))
            withAnimation(.smooth(duration: 0.2)) { late = true }
        }
    }
}

private struct ProfileFacts: Equatable {
    var read = false
    var config = JSONValue.null
    var managed: ManagedStatus?
    var versions = ConfigVersions()

    init() {}

    /// Nil while the model has another configuration, or reads this one.
    @MainActor
    init?(_ model: ConfigModel, name: String?, inUse: Bool) {
        guard model.switching == nil, model.requested == nil else { return nil }
        if inUse {
            guard model.viewing == nil, model.generation != nil else { return nil }
            self.init(config: model.effective, managed: model.store.managed, versions: model.versions)
        } else {
            guard model.viewing == name, let other = model.other, let config = other.configuration else { return nil }
            self.init(config: config, managed: other.managed, versions: model.versions)
        }
    }

    private init(config: JSONValue, managed: ManagedStatus?, versions: ConfigVersions) {
        read = true
        self.config = config
        self.managed = managed
        self.versions = versions
    }
}

// MARK: - Its text

struct ProfileTextPage: View {
    let app: AppModel
    @Bindable var model: ConfigModel
    @State private var jump: Int?

    var body: some View {
        VStack(spacing: 0) {
            if let whole = model.followedText {
                CodeEditor(text: .constant(whole), editable: false, jump: $jump)
            } else {
                CodeEditor(text: $model.draft, editable: !model.readOnly, jump: $jump)
                EditorStatus(model: model, jump: $jump)
            }
        }
        .workspacePage()
        .navigationTitle(phoneText("Source text"))
        .navigationSubtitle([model.editorProfile, model.viewing == nil ? nil : TextTable.text(.message, "profile_unused")].compactMap { $0 }.joined(separator: " · "))
        .navigationBarTitleDisplayMode(.inline)
        .navigationBarBackButtonHidden(model.keepDraft)
        .toolbar {
            if model.keepDraft {
                ToolbarItem(placement: .cancellationAction) {
                    CancelButton {
                        model.revertDraft()
                        app.showsText = false
                    }
                    .disabled(model.saving)
                }
            }
        }
    }
}

// MARK: - Asking first

extension View {
    /// The sheets and questions about the configurations, on the stack their pages are in.
    func profileRequests(_ app: AppModel) -> some View { modifier(ProfileDialogs(app: app)) }
}

private struct ProfileDialogs: ViewModifier {
    let app: AppModel

    func body(content: Content) -> some View {
        @Bindable var asking = app.asking
        content
            .sheet(item: $asking.naming) { naming in
                if let model = app.window.keptConfig { ProfileNameSheet(app: app, model: model, naming: naming) }
            }
            .sheet(item: $asking.sharing) { sharing in
                SharePage(model: sharing).overlay(alignment: .bottom) { SaidLayer(said: app.window.said) }
            }
            .alert(
                phoneText("Delete configuration “\(asking.deleting ?? "")”?"), isPresented: Binding(get: { asking.deleting != nil }, set: { if !$0 { asking.deleting = nil } }),
                presenting: asking.deleting
            ) { name in
                Button(phoneText("Delete"), role: .destructive) {
                    app.window.keptConfig?.deleteProfile(name) { if app.shownProfile == name { app.shownProfile = nil } }
                }
                Button(phoneText("Cancel"), role: .cancel) {}
            } message: { name in
                if let followed = DeviceLinks.followed(by: DeviceLinks.followers(of: name, in: app.store.links)) { Text(followed) }
            }
            .alert(
                phoneText("Stop following and keep “\(asking.stopping ?? "")”?"), isPresented: Binding(get: { asking.stopping != nil }, set: { if !$0 { asking.stopping = nil } }),
                presenting: asking.stopping
            ) { name in
                Button(phoneText("Stop following")) { app.store.stopFollowing(name) }
                Button(phoneText("Cancel"), role: .cancel) {}
            }
            .alert(
                phoneText("Discard the unsaved draft?"), isPresented: Binding(get: { app.window.keptConfig?.confirmDiscard == true }, set: { app.window.keptConfig?.confirmDiscard = $0 })
            ) {
                Button(phoneText("Discard draft and continue"), role: .destructive) { app.window.keptConfig?.discardAndContinue() }
                Button(phoneText("Cancel"), role: .cancel) { app.showsText = true }
            }
    }
}

/// Names a new configuration, or renames.
private struct ProfileNameSheet: View {
    let app: AppModel
    let model: ConfigModel
    let naming: ProfileNaming
    @State private var name = ""
    @FocusState private var typing: Bool
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            WorkspaceForm {
                Section {
                    TextField(phoneText("Name"), text: $name, prompt: Text(phoneText("For example, Home or Work")))
                        .focused($typing).autocorrectionDisabled().submitLabel(.done)
                        .onSubmit { if problem == nil, !trimmed.isEmpty { done() } }
                    if let problem { Text(problem).font(.subheadline).foregroundStyle(Theme.danger) }
                }
            }
            .workspacePage()
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button(phoneText("Cancel")) { dismiss() } }
                ToolbarItem(placement: .confirmationAction) { Button(phoneText("OK"), action: done).disabled(trimmed.isEmpty || problem != nil) }
            }
        }
        .presentationDetents([.medium])
        .onAppear {
            switch naming {
            case .rename(let old): name = old
            case .copy(let from): name = ImportPlan.profileName(from + phoneText(" copy"), taken: Set(model.profiles.map(\.name)))
            case .blank: break
            }
            typing = true
        }
    }

    private var title: String {
        switch naming {
        case .blank: phoneText("New blank configuration")
        case .copy(let from): phoneText("Duplicate “\(from)”")
        case .rename(let old): phoneText("Rename “\(old)”")
        }
    }

    private var trimmed: String { name.trimmingCharacters(in: .whitespaces) }

    /// Said only once it is so.
    private var problem: String? {
        if trimmed.hasPrefix(".") || trimmed.contains(where: { "/\\:".contains($0) }) || trimmed.rangeOfCharacter(from: .controlCharacters) != nil {
            return phoneText("Names can’t contain / \\ : or start with a dot.")
        }
        if trimmed.utf8.count > 100 { return phoneText("Name too long") }
        let mine: String? = if case .rename(let old) = naming { old } else { nil }
        return trimmed != mine && (trimmed == "默认" || model.profiles.contains { $0.name == trimmed }) ? phoneText("Name already in use") : nil
    }

    private func done() {
        let new = trimmed
        switch naming {
        case .blank: model.createBlankProfile(new) { open(new) }
        case .copy(let from): model.createProfile(new, from: from) { open(new) }
        case .rename(let old):
            if old != new { model.renameProfile(old, to: new) { if app.shownProfile == old { app.shownProfile = new } } }
        }
        dismiss()
    }

    private func open(_ new: String) {
        app.shownProfile = nil
        Task { await app.openSoon(profile: new) }
    }
}
