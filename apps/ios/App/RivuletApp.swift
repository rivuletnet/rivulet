import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

@main
struct RivuletApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @State private var model: AppModel
    @Environment(\.scenePhase) private var phase

    init() {
        // The model and the views cache some of the generated phrases.
        TextTable.language = PhoneLanguage.current.rawValue
        _model = State(initialValue: AppModel())
    }

    var body: some Scene {
        WindowGroup {
            RootView(model: model)
                .environment(\.locale, PhoneLanguage.locale)
                .task {
                    NetworkMenuStandIn.shown = Screenshot.networkMenu
                    AppDelegate.opened = { [model] tapped in model.open(tapped) }
                    AppDelegate.told = { [model] key in
                        model.window.showsNotices && model.store.attention.contains { $0.key == key }
                    }
                    if Screenshot.opens("activity") { model.window.activityOpen = true }
                    if Screenshot.opens("notices") {
                        try? await Task.sleep(for: .seconds(1.5))
                        model.window.noticesOpen = true
                    }
                    await model.launch()
                }
                .onChange(of: phase, initial: true) { _, phase in
                    let active = phase == .active
                    model.window.inUse = { active }
                    model.setActive(active)
                    // The system's own questions come up while the app is still there.
                    model.window.sharing.setActive(phase != .background)
                    if active { model.window.sharing.tryAgain() }
                    if phase == .background { model.tellSample() }
                }
        }
    }
}

/// The pages of the Mac's sidebar: the first four as tabs, the rest on the "更多" tab, a
/// page of their own with each one's state (``MoreView``).
struct RootView: View {
    @Bindable var model: AppModel
    @Environment(\.horizontalSizeClass) private var width
    /// What the pairing page followed, said once it is gone.
    @State private var followed: String?
    /// The pairing page waits for the import's sheet to be gone.
    @State private var pairing: String?

    var body: some View {
        Group {
            if model.showFirstRun {
                FirstRunView(app: model, guide: model.guide)
            } else {
                tabs
            }
        }
        .importAlerts(model: model, active: !model.showFirstRun)
        .fullScreenCover(isPresented: Bindable(model.window).settingUpTailscale) { TailscaleSetupPage(app: model) }
        // One whose login never came goes, once the kernel says so.
        .onChange(of: model.store.tailscale, initial: true) { model.window.tailscaleSetup.settle() }
        .onChange(of: model.store.configPath) { model.window.tailscaleSetup.settle() }
        .sheet(item: $model.joining, onDismiss: { followed.map(model.followed); followed = nil }) { joining in
            PairView(model: joining)
                .onChange(of: joining.followed) { _, name in
                    guard let name else { return }
                    followed = name
                    model.joining = nil
                }
                .onChange(of: joining.joined) { _, joined in
                    if let joined, !joining.follows { model.showPaired(joined.device) }
                }
        }
        .onOpenURL { url in
            if let code = DeviceLinks.code(url.absoluteString) { return model.openCode(code) }
            guard url.isFileURL else { return }
            model.opened(url)
        }
    }

    private var tabs: some View {
        TabView(selection: selection) {
            ForEach(AppModel.tabs) { page in
                Tab(value: TabKey.page(page)) {
                    content(page)
                        .background { if page == .rules { ruleGuard(.page(page)) } }
                } label: {
                    Label { Text(page.phoneTitle) } icon: {
                        page.glyph.image
                    }
                }
            }
            Tab(value: TabKey.more) {
                MoreView(model: model) { content($0) }
                    .background { ruleGuard(.more) }
            } label: {
                Label { Text(phoneText("More")) } icon: { NavigationGlyph.more.tabImage }
            }
        }
        // Below the tab bar where it stands on top, or a notice would lie over it.
        .overlay { NoticeLayer(model: model.window).padding(.top, width == .regular ? 52 : 0) }
        // Above the tab bar where that stands below.
        .overlay(alignment: .bottom) { SaidLayer(said: model.window.said).padding(.bottom, width == .regular ? 0 : 54) }
        .onChange(of: model.window.config?.historyFocus) { _, focus in
            guard let focus else { return }
            model.showsText = false
            model.shownProfile = focus.profile
        }
        .onChange(of: model.window.page) { old, page in
            // The page of the last endpoint goes with it, back to the list it was opened from.
            if page == .overview, [.tailscale, .wireguard].contains(old), !model.store.endpoints.contains(where: { EndpointKind.page($0.type) == old }) {
                return model.closePage()
            }
            model.moved(from: old, to: page)
        }
        // From the configuration page or the nodes page.
        .sheet(item: Bindable(model.window).importer, onDismiss: {
            if let code = pairing { model.openPairing(code, follows: true) }
            pairing = nil
        }) { importer in
            ImportPage(app: model, model: importer) { code in
                pairing = code
                model.window.importer = nil
            }
        }
        // Messages from any page.
        .alert(model.message ?? "", isPresented: Binding(get: { model.message != nil }, set: { if !$0 { model.message = nil } })) {}
        // Writing into a managed configuration asks to take it over first.
        .takeoverConfirmation(store: model.window.other ?? model.window.keptConfig?.other ?? model.store)
        .modifier(NoticedRemoval(app: model))
        .alert(phoneText("Discard changes?"), isPresented: Bindable(model.window).confirmLeaving) {
            Button(phoneText("Discard changes"), role: .destructive) { model.window.discardAndLeave() }
            Button(phoneText("Keep editing"), role: .cancel) {}
        }
    }

    @ViewBuilder private func ruleGuard(_ tab: TabKey) -> some View {
        if selection.wrappedValue == tab, let rules = model.window.rules, rules.unsaved || rules.saving || rules.notingBusy || rules.committing {
            RuleTabGuard { index in
                let key = AppModel.tabs[safe: index].map(TabKey.page) ?? .more
                rules.leave { rules in
                    rules.close()
                    if key != tab { selection.wrappedValue = key }
                }
            }
        }
    }

    /// The tab for the page shown; a page on the "更多" tab selects that tab.
    private var selection: Binding<TabKey> {
        Binding(
            get: { model.atMoreRoot || !AppModel.tabs.contains(model.tab) ? .more : .page(model.tab) },
            set: { key in
                switch key {
                case .page(let page): model.tab = page
                case .more:
                    // It shows already: what is open over its pages stays.
                    guard model.window.other == nil else { return }
                    if let page = model.morePage {
                        model.openListed(page)
                    } else {
                        model.atMoreRoot = true
                    }
                }
            })
    }

    @ViewBuilder
    private func content(_ page: Page) -> some View {
        if model.offline && (page.readsKernel || !model.hasConfig && page.readsConfig) {
            if AppModel.tabs.contains(page) { NavigationStack { OfflinePage(app: model, page: page) } } else { OfflinePage(app: model, page: page) }
        } else {
            online(page)
        }
    }

    @ViewBuilder
    private func online(_ page: Page) -> some View {
        switch page {
        case .overview: HomeView(model: model)
        case .nodes: NodesView(app: model)
        // 连接 is the insight tab's second half (`WindowModel.page`).
        case .connections, .insight:
            InsightView(app: model)
        case .rules: RulesView(app: model)
        case .diagnose: DiagnoseView(app: model)
        case .config: ConfigView(app: model)
        case .logs: LogsView(app: model)
        case .tailscale: TailscaleEndpointPage(app: model)
        case .wireguard: WireGuardEndpointPage(app: model)
        case .settings: SettingsView(model: model)
        case .devices: DevicesView(app: model)
        }
    }
}

enum TabKey: Hashable {
    case page(Page)
    case more
}

extension Page {
    /// The connections view lives under Insights. The nodes tab and overview panel name the collection.
    var phoneTitle: String {
        switch self {
        case .connections: Page.insight.title
        case .nodes: phoneText("Nodes")
        default: title
        }
    }
}

private extension Page {
    /// Whether everything on the page comes from the running kernel.
    var readsKernel: Bool {
        switch self {
        case .connections, .insight, .diagnose: true
        default: false
        }
    }

    /// Whether there is nothing on it without a configuration.
    var readsConfig: Bool { [.nodes, .rules, .logs].contains(self) }
}

/// A page with nothing on it while the VPN is off, and the way to have something there.
struct OfflinePage: View {
    let app: AppModel
    let page: Page

    var body: some View {
        OfflineNote(app: app, page: page)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .workspacePage()
            .navigationTitle(page.phoneTitle)
            .navigationBarTitleDisplayMode(.inline)
    }
}

struct OfflineNote: View {
    let app: AppModel
    let page: Page

    var body: some View {
        ContentUnavailableView {
            Label(app.hasConfig ? phoneText("VPN disconnected") : phoneText("No configuration yet"), glyph: page.glyph)
        } description: {
            if case .stopped(let why?) = RunState.of(app) { FailureNote(why: why) }
        } actions: {
            Button(app.setupStep ?? phoneText("Start")) { if app.setupStep == nil { app.toggle() } else { app.openGuide() } }
                .buttonStyle(.glassProminent).controlSize(.large).padding(.top, 8)
        }
    }
}

/// TabView writes its binding *after* selecting the other controller. While a rule has a
/// draft, ask before that happens so the alert is on the visible editor. The framework
/// continues to receive all other delegate messages and takes back the delegate on exit.
private struct RuleTabGuard: UIViewControllerRepresentable {
    let select: (Int) -> Void

    func makeUIViewController(context: Context) -> Guard { Guard() }
    func updateUIViewController(_ controller: Guard, context: Context) { controller.select = select }
    static func dismantleUIViewController(_ controller: Guard, coordinator: ()) { controller.detach() }

    final class Guard: UIViewController, UITabBarControllerDelegate {
        var select: ((Int) -> Void)?
        private weak var tabs: UITabBarController?
        // UIKit queries delegate selectors on the main thread, through NSObject's nonisolated methods.
        nonisolated(unsafe) private weak var previous: UITabBarControllerDelegate?

        override func viewDidAppear(_ animated: Bool) {
            super.viewDidAppear(animated)
            guard let tabs = tabBarController, tabs.delegate !== self else { return }
            self.tabs = tabs
            previous = tabs.delegate
            tabs.delegate = self
        }

        func detach() {
            if let tabs, tabs.delegate === self { tabs.delegate = previous }
            select = nil
        }

        func tabBarController(_ controller: UITabBarController, shouldSelectTab tab: UITab) -> Bool {
            guard let index = controller.tabs.firstIndex(of: tab) else { return true }
            select?(index)
            return false
        }

        func tabBarController(_ controller: UITabBarController, shouldSelect viewController: UIViewController) -> Bool {
            guard let index = controller.viewControllers?.firstIndex(of: viewController) else { return true }
            select?(index)
            return false
        }

        override func responds(to selector: Selector!) -> Bool {
            super.responds(to: selector) || previous?.responds(to: selector) == true
        }

        override func forwardingTarget(for selector: Selector!) -> Any? { previous }
    }
}
