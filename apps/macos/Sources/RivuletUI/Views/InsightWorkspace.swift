import SwiftUI

/// 连接 is about who, 发现 about when. What is chosen of either is on the left.
package struct InsightWorkspace: View {
    @Bindable var model: WindowModel
    @State private var visibility: NavigationSplitViewVisibility = .all
    @State private var find = LinkSearch.Focus()
    @State private var panelHeight: CGFloat?
    @State private var reporting = false

    package var body: some View {
        let live = model.insightMode == .links
        let board = live ? model.board : nil
        NavigationSplitView(columnVisibility: $visibility) {
            InsightSidebar(window: model)
                .background { WorkspaceBackground(style: .directory).ignoresSafeArea() }
                .navigationSplitViewColumnWidth(min: 178, ideal: 236, max: 300)
        } detail: {
            GeometryReader { geo in
                let width = geo.size.width
                let search: CGFloat = width < 610 ? 106 : min(width * 0.20, 225)
                let picker = StatusRoom(width: width - search - InsightTitle.taken(model))
                Group {
                    if let board {
                        LinkWorkspace(window: model, state: model.links, board: board, panelHeight: $panelHeight)
                    } else if !live {
                        DiscoveryPage(window: model, report: model.discovery)
                    }
                }
                .toolbar {
                    ToolbarItem(placement: .navigation) {
                        InsightTitle(window: model, room: width - search - (live ? picker.taken : 170) - 60)
                    }.sharedBackgroundVisibility(.hidden)
                    ToolbarSpacer(.flexible, placement: .primaryAction)
                    if let board {
                        ToolbarItem(placement: .primaryAction) {
                            LinkStatusPicker(state: model.links, board: board, compact: picker == .words, narrow: picker == .menu)
                        }.sharedBackgroundVisibility(picker == .menu ? .automatic : .hidden)
                    } else {
                        ToolbarItem(placement: .primaryAction) {
                            HStack(spacing: 14) {
                                Button { reporting = true } label: {
                                    Image(systemName: "doc.text.magnifyingglass").font(.system(size: 13, weight: .medium))
                                        .frame(width: 20, height: 24).contentShape(Rectangle())
                                }.buttonStyle(.plain).foregroundStyle(Theme.t2).help(L("诊断报告")).accessibilityLabel(L("诊断报告"))
                                DiscoveryNetworkMenu(window: model, report: model.discovery)
                            }
                        }.sharedBackgroundVisibility(.hidden)
                    }
                    ToolbarItem(placement: .primaryAction) {
                        LinkSearch(query: live ? $model.links.search : Bindable(model.discovery).search, focus: find,
                                   placeholder: L("搜索%@", model.insightMode.title))
                            .frame(width: search)
                    }.sharedBackgroundVisibility(.hidden)
                }
            }
            .frame(minWidth: 446)
            // Table and column header materials end below the transparent toolbar.
            .clipped()
            .background { WorkspaceBackground(style: .toolbar).ignoresSafeArea() }
            .overlay(alignment: .bottom) { SaidLayer(said: model.said) }
        }
        .navigationSplitViewStyle(.balanced)
        .toolbarBackgroundVisibility(.hidden, for: .windowToolbar)
        .sheet(isPresented: $model.examining) { ExamineSheet(window: model) }
        .sheet(isPresented: $reporting) { ReportSheet(store: model.store) }
        .background {
            Group {
                Button(L("显示连接")) { model.visit(.links) }.keyboardShortcut("1")
                Button(L("显示发现")) { model.visit(.discoveries) }.keyboardShortcut("2")
                Button(L("搜索")) { find.find() }.keyboardShortcut("f")
            }.opacity(0).allowsHitTesting(false).accessibilityHidden(true)
        }
    }

    /// How much of the status picker fits beside the page's name and its conditions.
    private enum StatusRoom {
        case counts, words, menu

        init(width: CGFloat) { self = width >= 490 ? .counts : width >= 360 ? .words : .menu }
        var taken: CGFloat { self == .counts ? 335 : self == .words ? 205 : 92 }
    }

    package static func makeWindow(_ model: WindowModel) -> NSWindow {
        model.appName = { AppIdentities.shared.identity($0)?.name }
        let host = NSHostingController(rootView: VStack(spacing: 0) {
            ConnectionBanner(store: model.store)
            InsightWorkspace(model: model)
        }
        .frame(minWidth: 730, minHeight: 488)
        .navigationTitle(L("洞察")))
        host.sceneBridgingOptions = [.toolbars, .title]
        let desktop = NSScreen.main?.visibleFrame.size ?? NSSize(width: 1280, height: 800)
        let initial = NSSize(width: max(730, min(1220, desktop.width - 56)),
                             height: max(488, min(738, desktop.height - 48)))
        let window = NSWindow(contentRect: NSRect(origin: .zero, size: initial),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered, defer: false)
        window.title = L("洞察")
        window.titleVisibility = .hidden
        window.titlebarAppearsTransparent = true
        window.toolbarStyle = .unified
        window.isReleasedWhenClosed = false
        window.contentViewController = host
        window.setContentSize(initial)
        return window
    }
}
