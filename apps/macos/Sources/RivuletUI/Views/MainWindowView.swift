import RivuletControl
import SwiftUI

/// The main window: the system's sidebar, toolbar and materials, following
/// the system's light or dark appearance. The toolbar carries only what belongs to the
/// whole device: activity, mode, capture and starting or stopping the kernel.
/// What belongs to one page stays in the page.
public struct MainWindowView: View {
    @Bindable var model: WindowModel
    /// The app's own settings, for the settings page.
    let settings: AppSettings?
    private weak var window: NSWindow?

    private var backdrop: WorkspaceBackground.Style {
        switch model.page {
        case .overview: .overview
        case .nodes, .settings, .tailscale, .wireguard: .directory
        case .rules, .config, .logs, .insight, .connections, .diagnose: .toolbar
        }
    }

    public init(model: WindowModel, settings: AppSettings? = nil) {
        self.model = model
        self.settings = settings
    }

    public var body: some View {
        let draft = model.nodes?.editing
        let editing = model.editingInPlace
        // Swap the native toolbar and sidebar in one layout pass. A crossfade of two
        // navigation hosts temporarily puts Cancel after the outgoing sidebar.
        VStack(spacing: 0) {
            // The editors fill the window, so it is above them here; beside the sidebar it is
            // above the page.
            if model.other != nil, editing { OtherProfileBar(model: model, editing: true) }
            if model.page == .insight {
                // The isolated screenshot host has no AppController.
                InsightWorkspace(model: model)
                    .navigationTitle(L("洞察"))
            } else if model.page == .overview, let service = model.setupGuide {
                ConfigGuide(model: model, service: service)
                    .overlay(alignment: .bottom) { SaidLayer(said: model.said) }
            } else if editing, let nodes = model.nodes, let draft {
                if draft.kind == .group {
                    FocusEditor(model: nodes, edit: draft).id(draft.id)
                } else {
                    AddNodeEditor(model: nodes, edit: draft).id(draft.id)
                }
            } else {
                browsing
            }
        }
        .transaction(value: editing) { $0.animation = nil }
        // AppKit can restore its own strip when the detail scroll view changes.
        .onChange(of: !editing, initial: true) { _, visible in
            window?.titlebarAppearsTransparent = visible
        }
        .frame(minWidth: 900, minHeight: 488)
        .takeoverConfirmation(store: model.other ?? model.config?.other ?? model.store)
        .confirmationDialog(L("放弃未保存的草稿？"), isPresented: $model.confirmLeaving, titleVisibility: .visible) {
            Button(L("放弃草稿并继续"), role: .destructive) { model.discardAndLeave() }
            Button(L("取消"), role: .cancel) {}
        }
        .sheet(item: $model.removing) { EndpointRemovalSheet(removal: $0) }
        .sheet(isPresented: $model.settingUpTailscale) { TailscaleSetupSheet(model: model) }
        .onChange(of: model.store.tailscale, initial: true) { model.tailscaleSetup.settle() }
        .onChange(of: model.store.configPath) { model.tailscaleSetup.settle() }
        // Here and not on one page: the first use may begin with it as well.
        .sheet(item: $model.joining) { joining in
            JoinSheet(model: joining)
                .onChange(of: joining.followed) { _, name in if name != nil { model.showFollowed() } }
                .onChange(of: joining.joined) { _, joined in if joined != nil, !joining.follows { model.showPaired() } }
        }
    }

    private var browsing: some View {
        NavigationSplitView {
            Sidebar(model: model)
                .navigationSplitViewColumnWidth(min: 176, ideal: 204, max: 290)
        } detail: {
            VStack(spacing: 0) {
                // The home page says it in place of its data.
                if model.page != .overview { ConnectionBanner(store: model.store) }
                OtherProfileBar(model: model)
                page
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .overlay { NoticeLayer(model: model) }
            // The rules say it over their list, clear of the details.
            .overlay(alignment: .bottom) { if model.page != .rules { SaidLayer(said: model.said) } }
            .background { WorkspaceBackground(style: backdrop).ignoresSafeArea() }
            .toolbarBackgroundVisibility(.hidden, for: .windowToolbar)
            .navigationTitle(model.pageTitle)
            .navigationSubtitle(pageSubtitle)
            .toolbar {
                DeviceToolbar(model: model)
            }
        }
        .navigationSplitViewStyle(.balanced)
        // The unified title bar sits above the proposed detail height.
        .frame(minWidth: 900, minHeight: 488)
        .sheet(item: $model.importer) { importer in
            ImportSheet(model: importer, sharing: model.sharing) { model.closeImport() }
        }
        .sheet(isPresented: $model.showsUpdate) { UpdateSheet(model: model) }
        .sheet(item: $model.agentChange) { change in AgentChangeSheet(store: model.store, opened: change) }
        // A new endpoint's form, from the sidebar's +.
        .sheet(item: $model.adding) { editor in
            EndpointSheet(editor: editor) { name in
                model.added(name)
                model.open(endpoint: name)
            }
        }
        // ⌘1–⌘9 switch pages, as the sidebar lists them, on every page.
        .background {
            ForEach(Array(Sidebar.order(model).prefix(9).enumerated()), id: \.offset) { i, item in
                Button("") { Sidebar.choose(item, in: model) }
                    .keyboardShortcut(KeyEquivalent(Character("\(i + 1)")), modifiers: .command)
                    .hidden()
            }
        }
    }

    @ViewBuilder
    private var page: some View {
        switch model.page {
        case .overview:
            HomePage(model: model)
        case .nodes:
            if let m = model.nodes { NodesPage(model: m) { model.beginAdding() } }
        case .connections, .insight:
            EmptyView()
        case .logs:
            if let m = model.logs {
                LogsPage(model: m, open: model.openLog) { id in
                    model.store.networkName(id)
                }
            }
        case .rules:
            if let m = model.rules { RulesPage(model: m) }
        case .diagnose:
            DiagnosePage(model: model.diagnose)
        case .config:
            if let m = model.config {
                ConfigPage(model: m, settings: settings, sharing: model.sharing, beginImport: { model.beginImport() },
                           openPage: { model.openConfigTarget($0, of: m.viewing) })
            }
        case .tailscale:
            TailscalePage(model: model.tailscalePage, focus: $model.tailscalePeer, settings: settings)
        case .wireguard:
            WireGuardPage(model: model.wireguardPage, stats: model.stats)
        case .settings:
            if let settings {
                SettingsPaneView(pane: model.settingsPane, settings: settings, store: model.store) { model.perform(.openUpdate) }
            } else {
                ContentUnavailableView(L("设置"), object: .settings)
            }
        }
    }
}

/// Shown above every page while the kernel is not connected.
struct ConnectionBanner: View {
    let store: KernelStore

    var body: some View {
        if !store.status.isOpen {
            HStack(spacing: 8) {
                Dot(color: StatusText.color(store.status))
                Text(StatusText.line(store)).lineLimit(2)
                Spacer()
                Text(L("自动重连中")).foregroundStyle(Theme.t4)
            }
            .font(.system(size: 12))
            .foregroundStyle(Theme.t2)
            .padding(.horizontal, 16).padding(.vertical, 8)
            .background(Theme.danger.opacity(0.12))
            .foregroundStyle(.primary)
        }
    }
}

extension MainWindowView {
    /// The main window: a standard titled window with a unified toolbar that SwiftUI's
    /// `.toolbar`, `.navigationTitle` and `.searchable` fill.
    @MainActor
    public static func makeWindow(model: WindowModel, settings: AppSettings? = nil) -> NSWindow {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1040, height: 680),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView], backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        window.toolbarStyle = .unified
        var view = MainWindowView(model: model, settings: settings)
        view.window = window
        let host = NSHostingController(rootView: view)
        host.sceneBridgingOptions = [.toolbars, .title]
        window.contentViewController = host
        window.setContentSize(NSSize(width: 1040, height: 680))
        return window
    }
}

/// For the screenshot tool: the sidebar's and the inspector's contents as plain views.
/// Those panels sit on glass, which composites in the window server and does not draw
/// into an offscreen capture, contents included; the tool draws these in their place.
@MainActor
public enum GlassStandIns {
    /// Enabled once by the bitmap renderer, before creating any windows.
    package static var renderingOffscreen: Bool {
        get { GlassRendering.offscreen }
        set { GlassRendering.offscreen = newValue }
    }

    public static func sidebar(_ model: WindowModel) -> AnyView {
        if model.insightDetached {
            return AnyView(InsightSidebar(window: model)
                .padding(.top, 52).background { WorkspaceBackground(style: .directory) })
        }
        return AnyView(Sidebar(model: model).safeAreaPadding(.top, 52))
    }

    /// What the current page's inspector shows, when it is open.
    public static func inspector(_ model: WindowModel) -> AnyView? {
        switch model.page {
        case .nodes:
            guard let m = model.nodes else { return nil }
            if let tag = m.source { return AnyView(SourceInspector(model: m, tag: tag)) }
            return m.editing != nil ? AnyView(ComponentEditor(model: m)) : nil
        default:
            return nil
        }
    }
}

extension WindowModel {
    public var editingInPlace: Bool {
        if page == .overview { return setupGuide != nil }
        guard page == .nodes, let edit = nodes?.editing else { return false }
        return edit.kind == .group || edit.creationScope != nil
    }
}
