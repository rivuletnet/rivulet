import Foundation
import Network
import NetworkExtension
import Observation
import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI
@preconcurrency import UserNotifications

/// The app's state for its whole life: the VPN, the kernel store (connected while the VPN
/// runs) and the page models, which exist while the app is in the foreground.
@MainActor @Observable
final class AppModel {
    let store: KernelStore
    let window: WindowModel
    let tunnel: TunnelController
    let devices: DevicesModel
    @ObservationIgnored private let links: LinkCalls
    /// The pairing page, while it is open.
    var joining: JoinModel?
    /// Sample data instead of the network extension, for screenshots and the Simulator
    /// (`-sample YES`; `-sampleStopped YES` shows the VPN off).
    let sample: Bool
    private let network = NWPathMonitor()
    private(set) var checkRevision = 0
    var showFirstRun = false
    /// The first use, as far as it went.
    private(set) var guide: Guide!
    @ObservationIgnored private var shareQuestion: ShareQuestion?
    var hasConfig: Bool { configInfo != nil }
    /// The configuration file's size and age, and what the kernel says about it.
    private(set) var configInfo: ConfigFile.Info?
    private(set) var configCheck: ConfigFile.Check?
    /// A file another app opened with Rivulet (AirDrop, the share sheet, Files), waiting
    /// for the user to confirm that it replaces the configuration.
    var pendingImport: URL?
    /// How the last import went, until it is dismissed.
    var importResult: ConfigFile.Result?
    var message: String?
    /// The configuration whose page is open over their list, by name, and whether its text is.
    var shownProfile: String?
    var showsText = false
    /// What the configurations' menus ask.
    let asking = ProfileRequests()
    /// What of a configuration that is not in use is open over its page.
    var otherScope = NodeScope.all
    /// The files the app saved in a row, and the task that tells of them once all are.
    @ObservationIgnored private var files = FileTally()
    @ObservationIgnored private var telling: Task<Void, Never>?
    @ObservationIgnored private var opening: Task<Void, Never>?
    /// The files are about to be shown, because their notification was tapped.
    @ObservationIgnored private var showingFiles = false
    /// The page shown: the same pages as the Mac's sidebar. It is the window model's, so
    /// the shared views that open a page (`model.page = .nodes`) move the tab. The first
    /// four are tabs (``tabs``); the rest are pushed on the "更多" tab.
    ///
    /// The rules and nodes of a configuration that is not in use stay on the "更多" tab, over
    /// its page.
    var tab: Page {
        get { window.other == nil ? window.page : .config }
        set { window.page = newValue }
    }
    /// The page last open on the "更多" tab: choosing the tab again shows it, as the other
    /// tabs keep their pages. Going back to the list forgets it.
    var morePage: Page? { didSet { if morePage != .logs { leftLog = nil } } }
    /// What each page's search field holds, kept while the app runs: the page models that
    /// own the search exist only while their page is shown.
    var searches: [Page: String] = [:]
    /// The log line that was being read, for when its page shows again; nil at the newest.
    @ObservationIgnored var leftLog: (entry: LogEntry, at: UnitPoint)?
    /// Pages with a tab of their own; the others are on the "更多" tab.
    static let tabs: [Page] = [.overview, .nodes, .insight, .rules]
    /// Whether the "更多" tab shows its list rather than a page, which may still be the window's:
    /// opening any page clears it (`WindowModel.opened`).
    var atMoreRoot = false
    /// The tab the page on the "更多" tab was opened from, which its back button returns to;
    /// nil when that is the list.
    @ObservationIgnored private var origin: Page?
    /// The page was opened on the "更多" tab itself.
    @ObservationIgnored private var listed = false
    /// For screenshots: an editor to open once its page has loaded (`-editNode`,
    /// `-editRule`; Debug builds only, see ``Screenshot``).
    @ObservationIgnored private var pendingEdit = (node: Screenshot.editNode ?? Screenshot.openSource, rule: Screenshot.editRule, new: Screenshot.newRule)

    init(defaults: UserDefaults = .standard) {
        sample = defaults.bool(forKey: "sample") || defaults.bool(forKey: "sampleStopped")
        let connection: any KernelConnection
        var offlineLinks: any OfflineLinks = EmbeddedLinks()
        if sample {
            let kernel = SampleKernel()
            // `-home <scenario>`, `-insight <scenario>`: the sample's problems to show;
            // `-wireguard working`, `-tailscale login|passes|two`, `-endpoints none`: its endpoints' states.
            if let dir = Screenshot.conclusions {
                var shown = try? ConclusionSample.load(folder: URL(fileURLWithPath: dir), now: Date())
                // iOS has no system proxy to take over.
                shown?.conclusions.removeAll { $0.kind == .captureExternal }
                ConclusionSample.current = shown
            }
            if let s = Screenshot.home.flatMap(HomeScenario.init(rawValue:)) { kernel.showHome(s) }
            if let shown = Screenshot.notices { kernel.showNotices(arriving: shown == "arrive") }
            if let s = Screenshot.insight.flatMap(InsightScenario.init(rawValue:)) { kernel.showInsight(s) }
            if let s = Screenshot.report.flatMap(ReportScenario.init(rawValue:)) { kernel.showReport(s) }
            if let s = Screenshot.connections.flatMap(ConnectionsScenario.init(rawValue:)) { kernel.showConnections(s) }
            kernel.siteIcons = Screenshot.siteIcons.map { URL(fileURLWithPath: $0) }
            if let dir = Screenshot.realFlows { kernel.useRealFlows(from: URL(fileURLWithPath: dir)) }
            if let name = Screenshot.wifiName { kernel.showNetwork(named: name.isEmpty ? nil : name) }
            if Screenshot.wireGuardWorking { kernel.showWireGuardWorking() }
            if Screenshot.tailscaleLogin { kernel.showTailscaleLogin() }
            if Screenshot.twoTailscales { kernel.showTwoTailscales() }
            kernel.logsIn = Screenshot.tailscalePasses
            if let s = Screenshot.sources.flatMap(SampleKernel.SourceCase.init(rawValue:)) {
                kernel.respond(Methods.subscriptionList.name, with: SampleKernel.sources(s, now: Date()))
            }
            if Screenshot.noEndpoints { kernel.showNoEndpoints() }
            // The paired Mac and what follows it; nothing is paired without these.
            let follow = Screenshot.follow.flatMap(SampleKernel.FollowCase.init(rawValue:))
            switch Screenshot.links {
            case "open":
                kernel.showPhone(host: .connected)
                kernel.openToHost()
            case "viewing", "viewed":
                kernel.showPhone(host: .connected)
                kernel.pairMore()
                kernel.showViewing(SampleKernel.hostID, lately: Screenshot.links == "viewed")
            case "refusing":
                kernel.showPhone(host: .connected)
                kernel.refuseFollowing()
            case "asleep": kernel.showPhone(host: .asleep)
            case "lost": kernel.showPhone(host: .lost)
            case "removed": kernel.showPhone(host: .removed)
            case "none": kernel.showPhone()
            case nil where follow == nil: kernel.changeLinks { $0.devices = [] }
            default: kernel.showPhone(host: .connected)
            }
            if let follow { kernel.showFollow(follow) }
            kernel.showProfiles(none: Screenshot.firstRun)
            if let sample = Screenshot.value("rules").flatMap(RuleSample.init(rawValue:)) {
                kernel.showRules(sample, count: Screenshot.value("ruleCount").flatMap(Int.init))
            }
            kernel.keepCounting()
            if let lines = Screenshot.busy { kernel.keepBusy(lines: lines) }
            if let ms = Screenshot.slow { kernel.answersAfter = .milliseconds(ms) }
            if let method = Screenshot.refused { kernel.respond(method, with: RpcError(code: ErrorCode.invalidConfig, message: "refused")) }
            offlineLinks = kernel
            connection = kernel
            tunnel = TunnelController(fixed: defaults.bool(forKey: "sampleStopped") ? .disconnected : .connected)
        } else if let socket = Screenshot.kernelSocket {
            connection = RPCConnection(transport: UnixSocketTransport(path: socket))
            tunnel = TunnelController(fixed: Screenshot.vpn == nil ? .connected : .disconnected)
        } else {
            connection = RPCConnection(transport: UnixSocketTransport(path: SharedPaths.socket.path))
            tunnel = TunnelController()
        }
        store = KernelStore(connection: connection)
        window = WindowModel(store: store)
        links = LinkCalls(store: store, offline: offlineLinks) { [tunnel] in tunnel.loaded ? tunnel.isUp : nil }
        store.stopped = links
        devices = DevicesModel(calls: links)
        window.links = LinkInvestigation(preferences: defaults)
        window.sharing = Sharing(
            backend: sample && Screenshot.share != "real" ? SampleShare(Screenshot.share.flatMap(SampleShare.Scenario.init) ?? .near) : EmbeddedShare(),
            name: UIDevice.current.name)
        if !sample { window.tailscaleSetup.remember(in: defaults) }
        window.opened = { [weak self] page in
            guard let self else { return }
            if !Self.tabs.contains(page) {
                // Opened from the list of the "更多" tab, whichever row it was: back to that list.
                if atMoreRoot { (listed, origin) = (true, nil) }
                morePage = page
            }
            atMoreRoot = false
        }
        if let tab = Screenshot.tab.flatMap({ $0 == "home" ? Page.overview : Page(rawValue: $0) }) {
            window.page = tab
        }
        if let mode = Screenshot.insightMode.flatMap(InsightMode.init(rawValue:)) {
            window.insightMode = mode
        }
        if let range = Screenshot.range.flatMap(TrafficRange.init(rawValue:)) {
            window.range = range
        }
        if Screenshot.device { window.shownDevice = SampleKernel.hostID }
        if Screenshot.tab == "more" {
            atMoreRoot = true
        }
        tunnel.onStatus = { [weak self] status in self?.tunnelChanged(status) }
        // Files sent to this device go to the app's Documents, which "文件" shows under
        // 我的 iPhone › Rivulet; they are taken from the kernel while the app is open.
        store.taildropFolder = { Self.receivedFiles }
        store.onAlert = { [weak self] alert in self?.alerted(alert) }
        if !sample {
            network.pathUpdateHandler = { [weak self] _ in
                Task { @MainActor in self?.refreshConfig(force: true) }
            }
            network.start(queue: DispatchQueue(label: "dev.rivulet.config-path"))
        }
        // Not from a view: in the background there is none.
        AppDelegate.stopsAccess = { [weak self] id in await self?.stopAccess(id) }
        guide = Guide(app: self)
        shareQuestion = ShareQuestion(window.sharing)
        window.sharing.received = { [weak self] in self?.received($0) }
        window.sharing.missed = { [weak self] in self?.window.said.fail(phoneText("Transfer interrupted. Ask the sender to try again.")) }
        refreshConfig()
        showFirstRun = !hasConfig && (Screenshot.kernelSocket == nil || Screenshot.vpn != nil)
    }

    /// The kernel this app carries (its version), as `daemon.info` reports it.
    var kernelVersion: String { version() }

    /// Reads the configuration file's details again and has the kernel check it.
    func refreshConfig(force: Bool = false) {
        if sample {
            let list = (store.connection as? SampleKernel)?.response(Methods.profileList.name, as: [ProfileInfo].self) ?? []
            configInfo = list.first { $0.current }.map {
                ConfigFile.Info(file: ConfigFile.anchor, name: $0.name, size: 18_734, modified: Date().addingTimeInterval(-3 * 86_400), follows: $0.follows)
            }
            configCheck = configInfo.map { _ in .ok(vpn: true) }
            return
        }
        let info = ConfigFile.info()
        let changed = info != configInfo
        configInfo = info
        if force || changed { checkRevision += 1 }
        let revision = checkRevision
        guard info != nil else {
            configCheck = nil
            return
        }
        guard force || changed || configCheck == nil else { return }
        // The endpoints and this device's settings show while the VPN is off, too.
        if !tunnel.isUp { Task { await store.loadStopped() } }
        configCheck = nil
        Task {
            let check = await Task.detached {
                let file = ConfigFile.inUse()
                return ConfigFile.check(file, name: file.lastPathComponent)
            }.value
            if revision == checkRevision { configCheck = check }
        }
    }

    func launch() async {
        store.start()
        if let step = Screenshot.guide, showFirstRun {
            guide.source.input = AddressInput.sample + (step == "failed" ? "/fail" : "")
            guide.source.previewInput()
            for _ in 0..<50 where guide.path.isEmpty && step != "failed" { try? await Task.sleep(for: .milliseconds(100)) }
            if step == "connect" { guide.connect() }
            if step == "later" { leaveGuide(done: false) }
        }
        if let name = Screenshot.profile {
            await openSoon(profile: name)
            if let part = Screenshot.profilePart { open(part, of: name) }
        }
        if Screenshot.configText { showsText = true }
        if let code = Screenshot.pair { openPairing(code == "YES" ? "" : code, follows: false) }
        if Screenshot.links == "viewing" { await NotificationPermission.askOnce() }
        if let count = Screenshot.files, let kernel = store.connection as? SampleKernel {
            await NotificationPermission.askOnce()
            kernel.showFiles(count)
        }
        guard !sample else { return }
        // Loaded already when the app was started in the background (``stopAccess(_:)``).
        if !tunnel.loaded { await tunnel.load() }
        tunnelChanged(tunnel.status)
    }

    /// The control socket exists only while the extension runs, so the store connects then
    /// and does not keep retrying otherwise.
    private func tunnelChanged(_ status: NEVPNStatus) {
        if status == .disconnected { guide.lost() }
        guard !sample else {
            if status == .connected { store.reconnect() }
            return
        }
        switch status {
        case .connected: store.reconnect()
        case .disconnected, .invalid:
            Task {
                await store.connection.stop()
                await store.loadStopped()
            }
        default: break
        }
    }

    /// The sample has no extension: what that would post of who looks at this device while the app
    /// is out of sight.
    func tellSample() {
        guard sample, let item = store.attention.first(where: { if case .deviceViewing = $0.payload { true } else { false } }) else { return }
        Task { await Notifier(center: SystemNotificationCenter(), allows: { _ in true }).handle(.attentionRaised(item)) }
    }

    /// The page models follow the app into the foreground and out of it.
    func setActive(_ active: Bool) {
        if active {
            window.attach()
            refreshConfig()
            let edit = pendingEdit
            if edit.node != nil || edit.rule != nil || edit.new != nil {
                pendingEdit = (nil, nil, nil)
                Task {
                    // Once the page's model has loaded the configuration.
                    for _ in 0..<40 {
                        try? await Task.sleep(for: .milliseconds(250))
                        if let tag = edit.node, let nodes = window.nodes, nodes.store.summary.subscriptions.contains(tag) {
                            nodes.selection = tag
                            nodes.sourceTab = Screenshot.sourceTab.flatMap(NodesModel.SourceTab.init(rawValue:)) ?? .nodes
                            return
                        }
                        if let tag = edit.node, let nodes = window.nodes, nodes.tags.contains(tag) {
                            nodes.beginEdit(tag)
                            return
                        }
                        if let number = edit.rule, let rules = window.rules, rules.list.indices.contains(number - 1) {
                            rules.open(number - 1)
                            return
                        }
                        if let rows = edit.new, let rules = window.rules, !rules.list.isEmpty {
                            rules.add()
                            rules.choose(.other)
                            rules.editing?.draft.outbound = rules.store.directOutbound
                            rules.editing?.draft.rows = rows
                            return
                        }
                    }
                }
            }
        } else {
            window.detach()
        }
    }

    /// Where received files go.
    static var receivedFiles: URL {
        FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
    }

    /// What the store asks to announce. The items show in the ``NoticeLayer``.
    private func alerted(_ alert: RivuletKit.Alert) {
        if case .taildropReceived(let name, let from, let url) = alert { saved(name, from: from, url: url) }
    }

    /// The files saved in a row, told once all that wait are saved, in place of the
    /// extension's notification that they arrived. Not when that was tapped: they are shown.
    private func saved(_ name: String, from: String?, url: URL) {
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        let quietly = files.goesOn(now)
        if !quietly { files = FileTally() }
        let size = (try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0
        files.add(name, from: from, size: UInt64(size), at: now)
        guard telling == nil else { return }
        telling = Task {
            defer { telling = nil }
            await store.filesCollected()
            await Self.removeWaiting()
            guard !showingFiles, SharedDefaults.notifyTaildrop else { return }
            let (title, body) = (files.title(saved: true), files.body)
            guard await NotificationPermission.granted else {
                message = "\(title)\n\(body)"
                return
            }
            // The app is in the front, or was a moment ago: a banner, no sound.
            let content = PostedNotification(
                id: Self.savedID, title: title, body: body, level: quietly ? .passive : .active, sound: false, category: nil,
                thread: NotificationTopic.taildrop.rawValue, userInfo: [PostedNotification.revealKey: files.count == 1 ? name : "."]
            ).content
            try? await UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: Self.savedID, content: content, trigger: nil))
        }
    }

    private static let savedID = "taildrop.saved"

    /// The extension's notifications of files that waited go.
    private static func removeWaiting() async {
        let center = UNUserNotificationCenter.current()
        let shown = await center.deliveredNotifications().map(\.request.identifier).filter { $0.hasPrefix(Notifier.waitingPrefix) }
        if !shown.isEmpty { center.removeDeliveredNotifications(withIdentifiers: shown) }
    }

    /// Opens what a tapped notification is about, else the overview, where the notices are.
    func open(_ tapped: AppDelegate.Tapped) {
        switch tapped {
        case .none: open(.overview)
        case .target(let target):
            Task {
                guard await kernelRead() else { return open(.overview) }
                if let url = window.openNotice(target) { await UIApplication.shared.open(url) }
            }
        case .files(let name):
            showingFiles = true
            Task {
                defer { showingFiles = false }
                var name = name
                // Those that still wait are saved first.
                if name.isEmpty {
                    guard await kernelRead() else { return open(.overview) }
                    await store.filesCollected()
                    await telling?.value
                    let one = files.count == 1 && files.goesOn(UInt64(Date().timeIntervalSince1970 * 1000))
                    name = one ? files.name : "."
                }
                // Files shows one file itself, and the folder of several.
                await UIApplication.shared.open(SettingsView.filesURL(name))
            }
        }
    }

    /// Whether the kernel's state is here; waits for it while the app has just opened.
    private func kernelRead() async -> Bool {
        for _ in 0..<100 {
            if store.isRead { return true }
            if tunnel.loaded, !tunnel.isUp { return false }
            try? await Task.sleep(for: .milliseconds(100))
        }
        return false
    }

    /// Whether the VPN is off and there is no kernel to ask. Not while it starts, or stops
    /// to start again: a page then keeps what the kernel said.
    var offline: Bool { !tunnel.isUp && (sample || !store.status.isOpen) }

    /// Shows a page from anywhere, as a tab or on the "更多" tab.
    func open(_ page: Page) { tab = page }

    /// Opens the import's sheet.
    func beginImport() {
        window.beginImport(reader: ConfigFile.reader(sample: sample))
    }

    /// Opens it on the nodes page, to add nodes to the configuration in use.
    func beginAdding() {
        window.beginAdding(reader: ConfigFile.reader(sample: sample))
    }

    /// Shows a page from the "更多" tab's list, or the one left open over it.
    func openListed(_ page: Page) {
        (listed, origin) = (true, nil)
        open(page)
    }

    /// A page took another's place, whoever opened it.
    func moved(from old: Page, to page: Page) {
        if Self.tabs.contains(page) {
            (listed, origin) = (false, nil)
        } else if !listed, Self.tabs.contains(old) {
            origin = old
        }
    }

    /// Goes back from a page of the "更多" tab to where it was opened: its list, or a tab.
    func closePage() {
        morePage = nil
        shownProfile = nil
        showsText = false
        if let origin { open(origin) } else { atMoreRoot = true }
    }

    /// Shows an endpoint's page on the "更多" tab.
    func open(endpoint name: String) {
        // Gone, or not read yet: stay here rather than go to whatever page was last.
        guard store.endpoints.contains(where: { $0.name == name }) else { return }
        window.open(endpoint: name)
    }

    /// Shows an endpoint's page once the list has taken in what made it (a new endpoint, a
    /// form closing): a push in the same update as the list's change is dropped.
    func openSoon(endpoint name: String) async {
        try? await Task.sleep(for: .milliseconds(400))
        open(endpoint: name)
    }

    func toggle() {
        if tunnel.isOn || tunnel.busy {
            tunnel.stop()
        } else {
            Task { await tunnel.start() }
        }
    }

    var connected: Bool { tunnel.status == .connected && store.status.isOpen }

    /// Starts the VPN and waits until its kernel answers. Returns why it did not; nil when it
    /// does, or was given up.
    func connect() async -> VPNFailure? {
        await tunnel.start()
        while !connected, tunnel.isUp || tunnel.reading {
            guard !Task.isCancelled else { return nil }
            try? await Task.sleep(for: .milliseconds(100))
        }
        return connected || Task.isCancelled ? nil : tunnel.failure ?? VPNFailure(phoneText("Couldn’t connect. Try again."))
    }

    /// What is to be set up before the VPN can be started, if anything.
    var setupStep: String? {
        if !hasConfig { return guide.begun ? phoneText("Continue setup") : phoneText("Import configuration") }
        return tunnel.loaded && !tunnel.added ? phoneText("Continue setup") : nil
    }

    /// Opens the first use where it was left.
    func openGuide() {
        guide.resume()
        showFirstRun = true
    }

    /// Leaves the first use for the home page; `done` when there is nothing to come back to.
    func leaveGuide(done: Bool) {
        open(.overview)
        showFirstRun = false
        if done { guide = Guide(app: self) }
    }

    /// 跟随 · the device whose configuration it is.
    func kind(follows source: FollowSource) -> String {
        phoneText("Following · ") + (source.deviceName ?? devices.device(source.device)?.name ?? phoneText("Another device"))
    }

    /// The same of an endpoint that is the followed device's; nil for one added here.
    func origin(ofEndpoint name: String) -> String? {
        store.editable(name) ? nil : store.follow.map { kind(follows: $0.source) }
    }

    /// Something went well: said for a moment, for longer with a way to take it back.
    func tell(_ text: String, undo: (@MainActor () -> Void)? = nil, undoing: String = phoneText("Undo")) { window.said.tell(text, undo: undo, undoing: undoing) }

    /// The configuration `name` came here and is in use: its page, and a word of it with the way
    /// back to `before`, the one that was.
    func arrived(_ name: String, _ words: String, over before: String? = nil) {
        configCheck = nil
        refreshConfig(force: true)
        shownProfile = nil
        showsText = false
        open(.config)
        if let before {
            window.said.tell(words, about: name, undo: { [weak self] in self?.window.config?.switchProfile(before) }, undoing: TextTable.text(.message, "use_again", ["name": before]))
        } else {
            window.said.tell(words, about: name)
        }
        Task { await openSoon(profile: name) }
    }

    /// Shows a configuration's page with what it holds, which is read first. A slow answer does
    /// not keep the page waiting.
    func open(profile name: String) {
        opening?.cancel()
        guard let config = window.config, !config.keepDraft, (config.viewing ?? config.currentProfile) != name else { return shownProfile = name }
        config.view(name)
        opening = Task {
            for _ in 0..<25 where config.requested == name && !config.failedRead { try? await Task.sleep(for: .milliseconds(10)) }
            if !Task.isCancelled, tab == .config, !atMoreRoot { shownProfile = name }
        }
    }

    /// Shows a configuration's page once their list has it, as ``openSoon(endpoint:)``.
    func openSoon(profile name: String) async {
        for _ in 0..<50 where window.keptConfig?.profiles.contains(where: { $0.name == name }) != true {
            try? await Task.sleep(for: .milliseconds(100))
        }
        try? await Task.sleep(for: .milliseconds(400))
        if tab == .config, window.other == nil { shownProfile = name }
    }

    /// A page on part of the configuration on show: of the one in use the page itself, of
    /// another one `other`, over its own page.
    func open(_ target: ConfigTarget, of other: String?) {
        if let other {
            switch target {
            case .members(let scope): otherScope = scope
            case .sourceSettings(let name): otherScope = .source(name)
            default: break
            }
            window.openConfigTarget(target, of: other)
        } else if case .endpoint(let name) = target {
            open(endpoint: name)
        } else {
            window.openConfigTarget(target)
        }
    }

    /// Checks a configuration from Files or another app and starts using it as a new
    /// configuration, named after the file; the others stay as they are.
    func importConfig(_ url: URL) {
        Task {
            let before = await store.currentProfile()
            let result = await importAsProfile(url)
            discardOpened(url)
            if case .imported(let name) = result { arrived(name, TextTable.text(.message, "imported_using", ["name": name]), over: before) } else { importResult = result }
        }
    }

    private func importAsProfile(_ url: URL) async -> ConfigFile.Result {
        let file = url.lastPathComponent
        switch await Task.detached(operation: { ConfigFile.load(url) }).value {
        case .invalid(let reason):
            return .invalid(name: file, reason: reason)
        case .ok(let data, _, _):
            do {
                let name = ImportPlan.profileName(for: url, taken: Set((try? await store.profileNames()) ?? []))
                try await store.importProfile(name, config: String(decoding: data, as: UTF8.self))
                return .imported(name: name)
            } catch {
                return .invalid(name: file, reason: KernelStore.message(error))
            }
        }
    }

    /// Opens the pairing page, with a code when one was read already; `follows` goes on to a
    /// configuration of the other device.
    func openPairing(_ code: String = "", follows: Bool) {
        joining = JoinModel(calls: links, deviceName: UIDevice.current.name, code: code, follows: follows, networkDenied: LocalNetworkAccess.denied)
    }

    /// A code opened with the app says nothing of what it is for: without a configuration that
    /// is what is missing.
    func openCode(_ code: String) { openPairing(code, follows: !hasConfig) }

    /// Pairing for its own sake is done: that device's page.
    func showPaired(_ device: LinkedDevice) {
        joining = nil
        window.perform(.openDevice(device.id))
    }

    /// 关闭 in the notification that a device looks at this one, which may have started the app
    /// in the background only for this.
    func stopAccess(_ id: String) async {
        store.start()
        if !tunnel.loaded { await tunnel.load() }
        await devices.allow(.look, id, false).value
        if let refusal = devices.refusal(.look, id) { message = refusal.text }
    }

    /// A configuration of a paired device was just followed and is the one in use, as after
    /// importing one (``importConfig(_:)``).
    func followed(_ name: String) {
        configCheck = nil
        refreshConfig(force: true)
        if !links.online { tunnel.restart() }
        // The first run goes on to its next step instead.
        if showFirstRun { guide.arrived() } else { arrived(name, phoneText("Now following “\(name)”")) }
    }

    /// A file another app opened with Rivulet.
    func opened(_ file: URL) {
        if !hasConfig { showFirstRun = true }
        guard hasConfig, let text = try? ConfigFile.text(of: file), ShareSealed.isIn(text) else { return pendingImport = file }
        beginImport()
        window.importer?.previewFile(file)
        discardOpened(file)
    }

    /// A device nearby gave a configuration: another one here, or the first.
    private func received(_ given: ShareOpened) {
        if hasConfig {
            Task { await window.keep(given) { [weak self] in self?.refreshConfig(force: true) } }
        } else {
            showFirstRun = true
            guide.take(given)
        }
    }

    /// A file another app handed over by copying it into the app (AirDrop puts it in
    /// Documents/Inbox) is removed once dealt with, so it does not show among received files.
    func discardOpened(_ url: URL) {
        pendingImport = nil
        let inbox = Self.receivedFiles.appending(path: "Inbox").standardizedFileURL.path
        if url.standardizedFileURL.deletingLastPathComponent().path == inbox { try? FileManager.default.removeItem(at: url) }
    }
}

/// Whether the kernel runs, in the home page's words.
enum RunState: Equatable {
    case running
    case starting(String)
    case stopped(VPNFailure?)

    @MainActor
    static func of(_ app: AppModel) -> RunState {
        switch app.tunnel.status {
        case _ where app.tunnel.givingUp: .stopping
        case .connected:
            app.store.status.isOpen ? .running : .connecting
        case .connecting, .reasserting: .starting(phoneText("Starting"))
        case .disconnecting: .stopping
        default: app.tunnel.busy ? .starting(phoneText("Starting")) : .stopped(app.tunnel.failure)
        }
    }

    /// The VPN is there, and its kernel is about to answer.
    static let connecting = RunState.starting(phoneText("Connecting"))
    private static let stopping = RunState.starting(phoneText("Stopping"))

    var title: String {
        switch self {
        case .running: TextTable.text(.word, "tailscale_state.running")
        case .starting: phoneText("Starting")
        case .stopped: phoneText("Stopped")
        }
    }

    var color: Color {
        switch self {
        case .running: Theme.ok
        case .starting: Theme.temporary
        case .stopped: .secondary
        }
    }
}
