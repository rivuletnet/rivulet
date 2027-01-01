import AppKit
import Observation
import RivuletControl
import SwiftUI
import UserNotifications

/// The menu bar app: a status item with a popover, and a main window and a settings window
/// made on demand and released when closed.
@MainActor
public final class AppController: NSObject, NSApplicationDelegate, NSPopoverDelegate, NSWindowDelegate,
    UNUserNotificationCenterDelegate
{
    let settings = AppSettings()
    let store: KernelStore
    /// Posts the notifications; nil without the app's bundle (`swift run`).
    private(set) var notifier: Notifier?
    private var statusItem: NSStatusItem!
    private var popover: NSPopover?
    private var mainWindow: NSWindow?
    private var insightWindow: NSWindow?
    /// Windows on their way to the front, one after another.
    private var raising: Task<Void, Never>?
    private let links = LinkInvestigation(preferences: .standard)
    private var windowModel: WindowModel?
    private var sharing = Sharing()
    private var shareQuestion: ShareQuestion?
    /// A file the app was opened with, until it can show it.
    private var openedFile: URL?
    private var e2e: E2EDriver?
    private var wifiNames: WifiNameReader?
    /// Quitting has nothing more to say.
    private var leaving = false
    /// The app runs only because of a notification's button.
    private var launchedForNotice = false
    /// What the status item's picture shows, to make a new one only when it changes.
    private var statusPicture: MenuBarPicture?
    /// Suspend just the menu's traffic demand when the display or menu bar is hidden.
    private var screensAsleep = false
    private var menuBarVisible = true
    /// Bumped to drop an older observation of what the status item shows.
    private var menuBarTracking = 0
    #if DEBUG
    /// See `-menuBarTick`.
    private var menuBarTick: Double?
    #endif

    public override init() {
        var connection: any KernelConnection = RPCConnection(transport: UnixSocketTransport(candidates: AppSettings.socketCandidates))
        #if DEBUG
        // `-sample YES`: the sample kernel, to look at the menu bar without a kernel.
        if UserDefaults.standard.bool(forKey: "sample") {
            let kernel = SampleKernel()
            // `-sampleUpdate ready`: how its update stands (`UpdatePhase`).
            if let phase = UserDefaults.standard.string(forKey: "sampleUpdate") {
                let image = UserDefaults.standard.string(forKey: "sampleUpdateImage").flatMap { FileManager.default.contents(atPath: $0) }
                kernel.showUpdate(UpdatePhase(rawValue: phase), image: image)
            }
            connection = kernel
        }
        #endif
        store = KernelStore(connection: connection)
        super.init()
    }

    public func applicationDidFinishLaunching(_ notification: Notification) {
        let launch = Launch(notification)
        NSApp.setActivationPolicy(.accessory)
        NSApp.mainMenu = MainMenu.make(target: self)
        launchedForNotice = launch == .notification
        leaving = true
        if MoveToApplications.run() { return }
        leaving = false
        wifiNames = WifiNameReader(store: store)
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        if let button = statusItem.button {
            button.target = self
            button.action = #selector(statusItemClicked(_:))
            // A right click (or a Control-click) opens the menu instead of the popover.
            // Track the press before the auto-hidden menu bar starts retracting.
            button.sendAction(on: [.leftMouseDown, .rightMouseUp])
            button.setAccessibilityLabel("Rivulet")
            button.imagePosition = .imageOnly
        }
        NotificationCenter.default.addObserver(
            forName: NSWindow.didChangeOcclusionStateNotification, object: nil, queue: .main
        ) { [weak self] note in
            guard let window = note.object as? NSWindow else { return }
            MainActor.assumeIsolated {
                guard let self, window === self.statusItem.button?.window else { return }
                self.menuBarOcclusionChanged()
            }
        }
        let workspace = NSWorkspace.shared.notificationCenter
        for (name, asleep) in [(NSWorkspace.screensDidSleepNotification, true), (NSWorkspace.screensDidWakeNotification, false)] {
            workspace.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated {
                    self?.screensAsleep = asleep
                    self?.menuBarOcclusionChanged()
                }
            }
        }
        workspace.addObserver(
            forName: NSWorkspace.activeSpaceDidChangeNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.popover?.close()
                self?.menuBarOcclusionChanged()
            }
        }
        startCore(headless: false)
        observeMenuBar()
        MoveToApplications.watchForNewVersions()
        // `-openMainWindow YES` or `NO` decides about the window whoever launched the app. For
        // measuring, `-closeMainWindowAfter <seconds>` closes it again.
        #if DEBUG
        // `-menuBarCapture <png>`: after a few seconds, the status item's window as the
        // window server shows it, and how it is drawn (scales, frames), then quit.
        if let path = UserDefaults.standard.string(forKey: "menuBarCapture") {
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(4))
                captureMenuBar(to: path)
                NSApp.terminate(nil)
            }
        }
        // `-menuBarTick YES`: a new made-up speed every second, to measure what redrawing
        // the status item costs without a kernel.
        if UserDefaults.standard.bool(forKey: "menuBarTick") {
            Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
                MainActor.assumeIsolated {
                    guard let self else { return }
                    self.menuBarTick = Double.random(in: 1_000...9_000_000)
                    self.observeMenuBar()
                }
            }
        }
        #endif
        // For measuring: `-openPopover YES` opens the menu bar popover at launch.
        if UserDefaults.standard.bool(forKey: "openPopover") {
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(1))
                togglePopover(nil)
            }
        }
        // For checking the toolbar's start/stop button in every state: `-showToolbarDemo YES`.
        if UserDefaults.standard.bool(forKey: "showToolbarDemo") {
            openMainWindow()
            ToolbarDemo.show()
        }
        let defaults = UserDefaults.standard
        let asked = defaults.object(forKey: "openMainWindow") == nil ? nil : defaults.bool(forKey: "openMainWindow")
        if launch.opensWindow(asked: asked) {
            openMainWindow()
            let after = defaults.double(forKey: "closeMainWindowAfter")
            if after > 0 {
                Task {
                    try? await Task.sleep(for: .seconds(after))
                    mainWindow?.performClose(nil)
                }
            }
        }
        if let openedFile { open(file: openedFile) }
    }

    /// A shared configuration opened in Finder or from another app.
    public func application(_ application: NSApplication, open urls: [URL]) {
        guard let file = urls.first(where: \.isFileURL) else { return }
        if store.service == nil { openedFile = file } else { open(file: file) }
    }

    private func open(file: URL) {
        openedFile = nil
        openMainWindow()
        guard let model = windowModel else { return }
        if let service = unconfigured {
            model.page = .overview
            service.firstRun.resume()
            service.firstRun.preview(.file(file), service: service)
        } else {
            model.page = .config
            model.beginImport()
            model.importer?.previewFile(file)
        }
    }

    /// The service while this Mac has no configuration yet: what comes begins in the guide.
    private var unconfigured: ServiceController? {
        store.service.flatMap { $0.hasConfig || store.status.isOpen ? nil : $0 }
    }

    /// The program in the app shares with devices nearby from the pages of the main window.
    private func startSharing(_ service: ServiceController) {
        var backend: (any ShareBackend)? = service.env.bundledKernel.map(HelperShare.init)
        #if DEBUG
        // `-sample YES -share <scenario>`: stand-ins for the devices nearby (`SampleShare`).
        if let shown = UserDefaults.standard.string(forKey: "share").flatMap(SampleShare.Scenario.init) { backend = SampleShare(shown) }
        #endif
        sharing = Sharing(backend: backend, name: WindowModel.computerName)
        service.firstRun.share = backend
        sharing.received = { [weak self] given in
            guard let self, let model = windowModel else { return }
            if let service = unconfigured {
                model.page = .overview
                service.firstRun.take(given, service: service)
            } else {
                Task { await model.keep(given) }
            }
        }
        sharing.missed = { [weak self] in self?.windowModel?.said.fail(L("没收完，请对方再发一次")) }
        shareQuestion = ShareQuestion(sharing) { [weak self] in self?.mainWindow }
    }

    public func windowDidMiniaturize(_ notification: Notification) { windowShown(notification, false) }
    public func windowDidDeminiaturize(_ notification: Notification) { windowShown(notification, true) }

    private func windowShown(_ notification: Notification, _ shown: Bool) {
        if notification.object as? NSWindow === mainWindow { sharing.setActive(shown) }
    }

    public func applicationWillTerminate(_ notification: Notification) { sharing.close() }

    /// What runs whatever the screen: the store, the service, the end-to-end driver. The
    /// end-to-end test in the VM, which has no login session for windows, runs only this
    /// (`-e2eHeadless YES`, from `main.swift`).
    public func startCore(headless: Bool) {
        store.updateMemory = .standard
        store.taildropFolder = { [weak self] in self?.settings.receivedFilesFolder }
        if SystemNotificationCenter.available {
            let center = SystemNotificationCenter(categories: Attention.Action.categories + [QuitNotice.category])
            UNUserNotificationCenter.current().delegate = self
            // The app is back to show it.
            center.remove([QuitNotice.id])
            // What the app before the kernel's list remembered.
            UserDefaults.standard.removeObject(forKey: "announcedProblems")
            notifier = Notifier(
                center: center, allows: { [weak self] in self?.settings.notifies($0) ?? false },
                networkName: { [weak store] in store?.networkName($0) },
                toldInApp: { [weak self] in self?.windowModel?.showsNotices ?? false })
        }
        store.onAlert = { [weak self] alert in self?.notifier?.send(alert) }
        settings.notifiesChanged = { [weak store] topic in
            if topic == .subscriptions { Task { await store?.loadExpiries() } }
        }
        // Losing the kernel while the Mac sleeps is no outage.
        let workspace = NSWorkspace.shared.notificationCenter
        workspace.addObserver(forName: NSWorkspace.willSleepNotification, object: nil, queue: .main) { [weak store] _ in
            MainActor.assumeIsolated { store?.systemSleeping(true) }
        }
        workspace.addObserver(forName: NSWorkspace.didWakeNotification, object: nil, queue: .main) { [weak store] _ in
            MainActor.assumeIsolated { store?.systemSleeping(false) }
        }
        // `-e2eAdminRunner sudo`: the VM's end-to-end test runs the service commands with sudo.
        let admin: AdminRunner = UserDefaults.standard.string(forKey: "e2eAdminRunner") == "sudo" ? SudoAdmin() : AppleScriptAdmin()
        let service = ServiceController(registry: SystemDaemonRegistry(), admin: admin, env: .current())
        service.willStop = { [weak store] in store?.expectStop() }
        service.onStarted = { [weak store] in store?.serviceStarted() }
        store.openSettings = { [weak self] pane in self?.openSettings(pane) }
        // The SMAppService path upgrades in place; the admin path reinstalls instead.
        service.upgrader = { [weak store] binary in
            guard let store else { throw ServiceError("no store") }
            // The old kernel hands over to the new one: the connection drops for a moment.
            store.expectReconnect()
            let r = try await store.connection.call(Methods.daemonUpgrade, UpgradeRequest(binary: binary), timeout: .seconds(90))
            return r.newBuild
        }
        // Once installed, stopping and starting is the kernel's standby, without the password.
        service.standbySetter = { [weak store] on in
            guard let store else { throw ServiceError("no store") }
            return try await store.connection.call(Methods.standbySet, Standby(standby: on)).standby
        }
        // The kernel installs the bundled one itself; the reply to a restart comes before it stops.
        service.updater = { [weak store] binary, restart in
            guard let store else { throw ServiceError("no store") }
            _ = try await store.connection.call(
                Methods.daemonUpdate, UpdateRequest(binary: binary, restart: restart), timeout: .seconds(120))
        }
        // Turning the service on without a configuration: the home page has the guide.
        service.onNeedsConfig = { [weak self] in
            guard !headless else { return }
            self?.openMainWindow()
            self?.windowModel?.store.service?.firstRun.resume()
            self?.windowModel?.page = .overview
        }
        service.leave = { [weak self] records in await self?.leave(deleting: records) }
        store.service = service
        startSharing(service)
        store.start()
        // Approval granted in System Settings, a service changed from the terminal: re-read
        // the state whenever the app comes to the front.
        NotificationCenter.default.addObserver(forName: NSApplication.didBecomeActiveNotification, object: nil, queue: .main) {
            [weak self, weak service] _ in MainActor.assumeIsolated {
                service?.reconcile()
                self?.sharing.tryAgain()
            }
        }
        // `-e2eControl <dir>`: the end-to-end test drives the app through files.
        if let dir = UserDefaults.standard.string(forKey: "e2eControl") {
            let driver = E2EDriver(dir: dir, store: store)
            driver.start()
            e2e = driver
        }
    }

    // MARK: - Menu bar

    /// Redraws the status item when what it shows changes; nothing runs otherwise.
    private func observeMenuBar() {
        menuBarTracking += 1
        let generation = menuBarTracking
        withObservationTracking {
            updateStatusItem()
        } onChange: { [weak self] in
            Task { @MainActor in
                guard let self, self.menuBarTracking == generation else { return }
                self.observeMenuBar()
            }
        }
    }

    /// A new picture only when what it shows changes; only what is read here is observed,
    /// so the speed is not even read while it is hidden. A new picture each second costs
    /// little more than redrawing two text layers did.
    private func updateStatusItem() {
        guard let button = statusItem.button else { return }
        var tick: Double?
        #if DEBUG
        tick = menuBarTick
        #endif
        guard let picture = MenuBarPicture.read(store, display: settings.menuBarDisplay, visible: menuBarVisible, tick: tick),
              picture != statusPicture else { return }
        statusPicture = picture
        let image = MenuBarImage.image(display: picture.display, look: picture.look, down: picture.down, up: picture.up)
        // 4 pt each side rather than the 8 the system gives a variable-length item.
        let length = image.size.width + 8
        if statusItem.length != length { statusItem.length = length }
        button.image = image
        button.setAccessibilityValue(picture.spoken)
    }

    private func menuBarOcclusionChanged() {
        // A status item's backing window can stay occluded even on a visible
        // desktop after Mission Control. Only pause for a hidden full-screen bar.
        let hidden = NSApp.currentSystemPresentationOptions.contains(.fullScreen) && !NSMenu.menuBarVisible()
            && statusItem.button?.window?.occlusionState.contains(.visible) == false
        let visible = !screensAsleep && !hidden
        guard visible != menuBarVisible else { return }
        menuBarVisible = visible
        observeMenuBar()
    }

    @objc private func statusItemClicked(_ sender: Any?) {
        let event = NSApp.currentEvent
        if event?.type == .rightMouseUp || event?.modifierFlags.contains(.control) == true {
            showStatusMenu()
        } else {
            togglePopover(sender)
        }
    }

    /// The right-click menu: built when it opens, from what the store knows then.
    private func showStatusMenu() {
        popover?.performClose(nil)
        let menu = StatusMenu.make(store: store, settings: settings, actions: actions)
        // Set for this click only, so a left click keeps opening the popover.
        statusItem.menu = menu
        leaveDockOverFullScreen()
        statusItem.button?.performClick(nil)
        statusItem.menu = nil
        returnToDock()
    }

    /// The popover and the menu of an app in the Dock would open on the desktop, out of sight of
    /// another app's full screen. So the app is out of the Dock, which is hidden there, for as
    /// long as they are open.
    private func leaveDockOverFullScreen() {
        if NSApp.activationPolicy() == .regular, !Self.showsWindowsHere { NSApp.setActivationPolicy(.accessory) }
    }

    /// Whether a window opened now would be in sight. Over another app's full screen, the system
    /// shows no window of an app that is in the Dock; only opening one tells.
    private static var showsWindowsHere: Bool {
        let probe = NSWindow(
            contentRect: NSRect(origin: NSEvent.mouseLocation, size: NSSize(width: 1, height: 1)), styleMask: .borderless,
            backing: .buffered, defer: false)
        probe.isReleasedWhenClosed = false
        probe.alphaValue = 0
        probe.ignoresMouseEvents = true
        probe.orderFrontRegardless()
        defer { probe.close() }
        return probe.isOnActiveSpace
    }

    private func returnToDock() {
        if mainWindow != nil || insightWindow != nil { NSApp.setActivationPolicy(.regular) }
    }

    private var lastInFront: String?

    @objc private func togglePopover(_ sender: Any?) {
        if let popover, popover.isShown {
            let window = popover.contentViewController?.view.window
            let visibleHere = window?.isOnActiveSpace == true && window?.isVisible == true
            popover.performClose(sender)
            if visibleHere { return }
        }
        guard let button = statusItem.button else { return }
        let recent = browserInFront().map { RecentSites(app: $0, store: store) }
        let p = PopoverView(store: store, actions: actions, recent: recent).makePopover()
        p.delegate = self
        popover = p
        leaveDockOverFullScreen()
        // NSPopover tracks a status button's expanded interface itself.
        p.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
        guard p.isShown, let window = p.contentViewController?.view.window else {
            if popover === p {
                popover = nil
                store.setDemand("popover", false)
                returnToDock()
            }
            return
        }
        store.setDemand("popover", true)
        window.level = .popUpMenu
        window.makeKeyAndOrderFront(nil)
    }

    /// The browser the menu bar is opened over. It can leave Rivulet in front once closed:
    /// with none of its own windows open, that is still the app before.
    private func browserInFront() -> String? {
        let front = NSWorkspace.shared.frontmostApplication
        if front?.processIdentifier != ProcessInfo.processInfo.processIdentifier {
            let info = front?.bundleURL.flatMap(Bundle.init(url:))?.infoDictionary
            lastInFront = RecentSites.isBrowser(info ?? [:]) ? front?.bundleIdentifier : nil
        } else if NSApp.windows.contains(where: { $0.isVisible && $0.canBecomeMain }) {
            lastInFront = nil
        }
        return lastInFront
    }

    public func popoverWillShow(_ notification: Notification) {
        // Join the current full-screen Space before ordering the popover in.
        // The main window stays on its original desktop.
        guard let p = notification.object as? NSPopover, p === popover,
              let window = p.contentViewController?.view.window else { return }
        window.collectionBehavior = [.canJoinAllApplications, .fullScreenAuxiliary, .moveToActiveSpace, .transient, .ignoresCycle]
    }

    public func popoverDidClose(_ notification: Notification) {
        // Release the popover's views; the next click builds them again.
        guard let closed = notification.object as? NSPopover else { return }
        closed.contentViewController = nil
        guard closed === popover else { return }
        popover = nil
        store.setDemand("popover", false)
        returnToDock()
    }

    private var actions: AppActions {
        AppActions(
            openMainWindow: { [weak self] in self?.openMainWindow() },
            openSettings: { [weak self] in self?.openSettings() },
            openURL: { NSWorkspace.shared.open($0) },
            openPage: { [weak self] page in
                self?.openMainWindow()
                self?.windowModel?.page = page
            },
            quit: { NSApp.terminate(nil) },
            stopAndQuit: { [weak self] in
                Task {
                    guard let self, let service = self.store.service else { return }
                    if await service.stopAndWait() {
                        self.leaving = true
                        return NSApp.terminate(nil)
                    }
                    // Still running: stay, and show why it did not stop.
                    if self.popover?.isShown != true { self.togglePopover(nil) }
                }
            })
    }

    // MARK: - Windows

    public func openMainWindow() {
        if let mainWindow { return bringForward(mainWindow) }
        let model = windowModel ?? WindowModel(store: store)
        if windowModel == nil {
            model.links = links
            model.installed = ServiceEnvironment.systemConfig
            model.tailscalePage.scopePreferences = .standard
            model.tailscaleSetup.remember(in: .standard)
        }
        model.sharing = sharing
        model.softwareUpdate.reopen = { [weak self] app in
            try await MoveToApplications.reopen(app)
            // The proxy goes on, and so does the app. A window with a sheet keeps it from ending.
            guard let self else { return }
            leaving = true
            if let mainWindow { mainWindow.sheets.forEach { mainWindow.endSheet($0) } }
            NSApp.terminate(nil)
        }
        model.presentInsight = { [weak self] in self?.showInsightWindow() }
        model.inUse = { [weak self] in NSApp.isActive && self?.mainWindow?.occlusionState.contains(.visible) == true }
        let initial = windowModel == nil ? UserDefaults.standard.string(forKey: "page").flatMap(Page.init(rawValue:)) : nil
        if insightWindow == nil { model.attach() }
        let window = MainWindowView.makeWindow(model: model, settings: settings)
        window.setFrameAutosaveName("RivuletMain")
        if !window.setFrameUsingName("RivuletMain") { window.center() }
        window.delegate = self
        windowModel = model
        mainWindow = window
        bringForward(window)
        if let initial { model.page = initial }
        sharing.setActive(true)
    }

    /// Every way to a window ends here: wherever it was, covered, minimized, hidden or on another
    /// desktop, it is in front and takes the keyboard, on the desktop it was on.
    private func bringForward(_ window: NSWindow) {
        // A click on the Dock, in the popover or on a notification makes the menu bar app active
        // before it has menus, and the system then shows them without letting them open until
        // another app was in front: so the Dock goes in front for a moment.
        let withoutMenus = NSApp.isActive && NSApp.activationPolicy() == .accessory
        popover?.animates = false
        popover?.close()
        NSApp.setActivationPolicy(.regular)
        raising = Task { [weak self, weak window, raising] in
            await raising?.value
            if withoutMenus {
                NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.dock").first?.activate()
                await Self.until { !Self.inFront }
            }
            // A window ordered in before the desktop is back would stay on the full screen of the
            // app that was in front, under that app's menus. With no window yet the system may not
            // bring the app to the front at all, so that wait is short.
            await Self.until(tries: 6, Self.comeToFront)
            await Self.until { Self.showsWindowsHere }
            guard let self, let window, window === mainWindow || window === insightWindow else { return }
            NSApp.unhideWithoutActivation()
            if window.isMiniaturized { window.deminiaturize(nil) }
            window.makeKeyAndOrderFront(nil)
            await Self.until(Self.comeToFront)
        }
    }

    /// Whether the app is in front, asking for it when it is not. The polite `activate()` does
    /// nothing when the system saw no click for it, and any request can be lost just as the app
    /// comes into the Dock.
    private static func comeToFront() -> Bool {
        if !inFront { NSApp.activate(ignoringOtherApps: true) }
        return inFront
    }

    /// Closing a menu can leave the app thinking it is active when it is not.
    private static var inFront: Bool { NSApp.isActive && NSWorkspace.shared.frontmostApplication == .current }

    /// Waits for the window server, a second at most.
    private static func until(tries: Int = 20, _ done: () -> Bool) async {
        for _ in 0..<tries where !done() { try? await Task.sleep(for: .milliseconds(50)) }
    }

    /// Repeated requests raise the same workspace, including its frozen snapshot.
    private func showInsightWindow() {
        if let insightWindow { return bringForward(insightWindow) }
        guard let model = windowModel else { return }
        model.insightDetached = true
        let panel = InsightWorkspace.makeWindow(model)
        panel.setFrameAutosaveName("RivuletInsight")
        if !panel.setFrameUsingName("RivuletInsight") { panel.center() }
        panel.delegate = self
        insightWindow = panel
        bringForward(panel)
    }

    /// Settings are a page of the main window, in its sidebar.
    public func openSettings(_ pane: SettingsPane? = nil) {
        openMainWindow()
        windowModel?.openSettings(pane)
    }

    public func windowShouldClose(_ sender: NSWindow) -> Bool {
        if sender === mainWindow, let rules = windowModel?.rules {
            if rules.committing || rules.saving || rules.notingBusy || rules.setEditor?.busy == true && rules.setEditor?.changed == true { return false }
            if rules.unsaved {
                // The details ask, over the page they are on.
                windowModel?.page = .rules
                rules.leave { [weak sender] rules in
                    rules.close()
                    sender?.close()
                }
                return false
            }
        }
        guard sender === mainWindow, let nodes = windowModel?.nodes else { return true }
        if nodes.inspectorBusy { return false }
        guard nodes.inspectorDirty else { return true }
        let alert = NSAlert()
        let name = nodes.editing?.name ?? nodes.selection ?? ""
        alert.messageText = name.isEmpty ? L("放弃未保存的更改？") : L("放弃对「%@」的更改？", name)
        alert.addButton(withTitle: L("继续编辑"))
        alert.addButton(withTitle: L("放弃更改")).hasDestructiveAction = true
        alert.beginSheetModal(for: sender) { [weak sender] response in
            if response == .alertSecondButtonReturn { sender?.close() }
        }
        return false
    }

    /// Nothing is worked out for a window that is covered, minimized or on another space.
    public func windowDidChangeOcclusionState(_ notification: Notification) { noteSight() }

    private func noteSight() {
        guard let windowModel else { return }
        let insight = insightWindow?.occlusionState.contains(.visible)
        windowModel.insightSeen = insight ?? true
        let seen = [insight, mainWindow?.occlusionState.contains(.visible)].compactMap(\.self)
        let any = seen.isEmpty || seen.contains(true)
        if windowModel.seen != any { windowModel.seen = any }
    }

    public func windowWillClose(_ notification: Notification) {
        guard let window = notification.object as? NSWindow else { return }
        // Drop the window's views and data; only what the menu bar needs stays.
        window.contentViewController = nil
        if window === insightWindow {
            insightWindow = nil
            windowModel?.insightDetached = false
        } else if window === mainWindow {
            sharing.close()
            mainWindow = nil
            windowModel?.forgetOther()
            if insightWindow != nil { windowModel?.page = .overview }
        }
        if mainWindow == nil && insightWindow == nil {
            windowModel?.detach()
            if windowModel?.hasDraft != true { windowModel = nil }
            NSApp.setActivationPolicy(.accessory)
        }
        noteSight()
    }

    public func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        let event = NSAppleEventManager.shared().currentAppleEvent
        guard notifier != nil, !leaving,
            QuitNotice.isDue(capture: store.status.isOpen ? store.capture : nil, asked: .init(event), defaults: .standard)
        else { return .terminateNow }
        // Quitting goes on once the system has the notification.
        leaving = true
        Task {
            await QuitNotice.post()
            sender.terminate(nil)
        }
        return .terminateCancel
    }

    /// The app takes itself out, everything it had in the system gone: into the Trash, with
    /// `records` also what it kept in the user's Library.
    private func leave(deleting records: Bool) async {
        leaving = true
        await LoginItem.forget()
        let app = Bundle.main.bundleURL
        let alert = NSAlert()
        // Read while the app is still where its icon is looked for.
        if let icon = NSApp.applicationIconImage?.tiffRepresentation { alert.icon = NSImage(data: icon) }
        for window in [mainWindow, insightWindow] { window?.orderOut(nil) }
        do {
            try await NSWorkspace.shared.recycle([app])
            alert.messageText = L("Rivulet 卸载好了")
        } catch {
            alert.messageText = L("还差一步：把 Rivulet 移到废纸篓")
            NSWorkspace.shared.activateFileViewerSelecting([app])
        }
        alert.runModal()
        if records { AppRecords.remove() }
        // Not `terminate`, which would write the windows' places down again.
        exit(0)
    }

    /// 停止 in the notification that the proxy goes on: it may have started the app only for this.
    private func stopFromNotice() async {
        guard let service = store.service else { return }
        for _ in 0..<100 where !store.status.isOpen { try? await Task.sleep(for: .milliseconds(100)) }
        guard await service.stopAndWait() else { return openMainWindow() }
        guard launchedForNotice, mainWindow == nil else { return }
        leaving = true
        NSApp.terminate(nil)
    }

    public func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        openMainWindow()
        return false
    }

    // MARK: - Notifications

    public nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse
    ) async {
        let info = response.notification.request.content.userInfo
        let reveal = info[PostedNotification.revealKey] as? String
        let pressed = SystemNotificationCenter.buttonIDs.firstIndex(of: response.actionIdentifier)
        let action = pressed.flatMap { info[PostedNotification.actionKeys[$0]] as? String }.flatMap(Attention.Action.init(encoded:))
        let target = (info[PostedNotification.targetKey] as? String).flatMap(Attention.Action.init(encoded:))
        if pressed != nil, response.notification.request.identifier == QuitNotice.id { return await stopFromNotice() }
        await MainActor.run {
            if let reveal {
                NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: reveal)])
            } else if let action {
                perform(action)
            } else {
                // The notification itself opens what it is about.
                openMainWindow()
                if let target { perform(target) }
            }
        }
    }

    /// An attention item's button, from its notification or its row under the mark.
    func perform(_ action: Attention.Action) {
        switch action {
        case .open, .openEndpoint, .openSubscription, .openProvider, .openAgentChange, .openDevice, .removeEndpoint, .openUpdate: openMainWindow()
        default: break
        }
        guard let model = windowModel else {
            // No window yet: what acts on the kernel alone.
            switch action {
            case .restoreCapture: store.restoreCapture()
            case .updateManaged: store.updateManaged()
            case .temporaryDirect: store.captiveBypass()
            case .undoAgent(let id): store.undoAgent(id) { [weak self] in self?.perform(.openAgentChange(id)) }
            case .stopAccess(let id): store.disallow(id)
            case .openPortal(let url): URL(string: url).map { _ = NSWorkspace.shared.open($0) }
            default: break
            }
            return
        }
        if let url = model.perform(action) { NSWorkspace.shared.open(url) } else if case .login = action { openMainWindow() }
    }

    public nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        let content = notification.request.content
        let shown: UNNotificationPresentationOptions = content.interruptionLevel == .passive ? [.list]
            : content.sound == nil ? [.banner, .list] : [.banner, .list, .sound]
        // A reminder of what the kernel tells the app now, and the app in use the user.
        let reminder = content.userInfo[PostedNotification.sinceKey] as? String == String(PostedNotification.reminderSince)
        guard reminder else { return shown }
        return await MainActor.run { store.status.isOpen && windowModel?.showsNotices == true } ? [] : shown
    }
}

/// The app's menus. A menu bar app normally has none, but once the main window puts the
/// app in the Dock, editing shortcuts (⌘C, ⌘V, ⌘A), ⌘W, ⌘Q and ⌘, need them.
@MainActor
enum MainMenu {
    static func make(target: AppController) -> NSMenu {
        let main = NSMenu()
        let app = NSMenu(title: "Rivulet")
        app.addItem(withTitle: L("关于 Rivulet"), action: #selector(NSApplication.orderFrontStandardAboutPanel(_:)), keyEquivalent: "")
        app.addItem(.separator())
        let settings = app.addItem(withTitle: L("设置…"), action: #selector(AppController.showSettings(_:)), keyEquivalent: ",")
        settings.target = target
        app.addItem(.separator())
        app.addItem(withTitle: L("隐藏 Rivulet"), action: #selector(NSApplication.hide(_:)), keyEquivalent: "h")
        app.addItem(.separator())
        app.addItem(withTitle: L("退出 Rivulet"), action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        main.addItem(submenu(app))

        let edit = NSMenu(title: L("编辑"))
        edit.addItem(withTitle: L("撤销"), action: Selector(("undo:")), keyEquivalent: "z")
        edit.addItem(withTitle: L("重做"), action: Selector(("redo:")), keyEquivalent: "Z")
        edit.addItem(.separator())
        edit.addItem(withTitle: L("剪切"), action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        edit.addItem(withTitle: L("拷贝"), action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        edit.addItem(withTitle: L("粘贴"), action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        edit.addItem(withTitle: L("全选"), action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        edit.addItem(.separator())
        let find = edit.addItem(withTitle: L("查找"), action: #selector(NSResponder.performTextFinderAction(_:)), keyEquivalent: "f")
        find.tag = NSTextFinder.Action.showFindInterface.rawValue
        main.addItem(submenu(edit))

        let window = NSMenu(title: L("窗口"))
        window.addItem(withTitle: L("最小化"), action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
        window.addItem(withTitle: L("关闭"), action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        main.addItem(submenu(window))
        NSApp.windowsMenu = window
        return main
    }

    private static func submenu(_ menu: NSMenu) -> NSMenuItem {
        let item = NSMenuItem(title: menu.title, action: nil, keyEquivalent: "")
        item.submenu = menu
        return item
    }
}

#if DEBUG
extension AppController {
    /// See `-menuBarCapture`.
    func captureMenuBar(to path: String) {
        guard let button = statusItem.button, let window = button.window else { return }
        var lines = ["window \(window.windowNumber) backingScaleFactor \(window.backingScaleFactor) frame \(window.frame)"]
        func walk(_ view: NSView, _ depth: Int) {
            let frame = view.convert(view.bounds, to: nil)
            let scale = view.layer.map { "contentsScale \($0.contentsScale)" } ?? "no layer"
            lines.append(String(repeating: "  ", count: depth) + "\(type(of: view)) \(frame) \(scale)")
            for sub in view.subviews { walk(sub, depth + 1) }
        }
        walk(button, 0)
        FileHandle.standardError.write((lines.joined(separator: "\n") + "\n").data(using: .utf8)!)
        // The window server composites status items itself, so screencapture cannot reach
        // this window; the button as this process draws it, at the window's scale.
        if let rep = button.bitmapImageRepForCachingDisplay(in: button.bounds) {
            button.cacheDisplay(in: button.bounds, to: rep)
            try? rep.representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: path))
            lines.append("\(path): \(rep.pixelsWide)×\(rep.pixelsHigh) pixels")
        }
        lines.append("image \(button.image.map { "\($0.size) template \($0.isTemplate)" } ?? "none")")
        FileHandle.standardError.write((lines.dropFirst(lines.count - 2).joined(separator: "\n") + "\n").data(using: .utf8)!)
    }
}
#endif

extension AppController {
    @objc func showSettings(_ sender: Any?) {
        openSettings()
    }
}
