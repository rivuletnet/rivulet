import RivuletControl
import SwiftUI

enum SidebarItem: Hashable {
    case page(Page)
    case endpoint(String)
}

struct Sidebar: View {
    let model: WindowModel
    @State private var removal: EndpointRemoval?
    @State private var hovered: SidebarItem?
    @FocusState private var focused: SidebarItem?
    @Namespace private var selection
    @Environment(\.colorScheme) private var scheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private static let pages: [Page] = [.overview, .nodes, .rules, .config]
    private static let tools: [Page] = [.insight, .logs]

    /// The shortcuts and arrow navigation follow the same order as the visible rows.
    static func order(_ model: WindowModel) -> [SidebarItem] {
        (pages + tools).map(SidebarItem.page) + model.store.endpoints.map { .endpoint($0.name) } + [.page(.settings)]
    }

    static func choose(_ item: SidebarItem, in model: WindowModel) {
        switch item {
        case .page(let page):
            model.page = page
        case .endpoint(let name): model.open(endpoint: name)
        }
    }

    /// Another configuration's pages belong to the configuration page: the rows lead to those
    /// of the one in use.
    private var selected: SidebarItem { model.other != nil ? .page(.config) : model.shownEndpoint.map(SidebarItem.endpoint) ?? .page(model.page) }
    private var dark: Bool { scheme == .dark }

    var body: some View {
        VStack(spacing: 0) {
            ScrollViewReader { scroll in
                ScrollView {
                    VStack(spacing: 2) {
                        ForEach(Self.pages) { page in row(.page(page), page, page.title) }
                        Color.clear.frame(height: 12).accessibilityHidden(true)
                        ForEach(Self.tools) { page in row(.page(page), page, page.title) }
                        endpoints
                    }
                    .padding(.horizontal, 11).padding(.top, 14).padding(.bottom, 10)
                }
                .scrollBounceBehavior(.basedOnSize)
                .onChange(of: selected, initial: true) { _, item in
                    if item != .page(.settings) { scroll.scrollTo(item) }
                }
            }
            row(.page(.settings), .settings, Page.settings.title)
                .padding(.horizontal, 11).padding(.vertical, 10)
        }
        .background { SidebarWash().ignoresSafeArea() }
        .animation(reduceMotion ? nil : .smooth(duration: 0.21), value: selected)
        .sheet(item: $removal) { EndpointRemovalSheet(removal: $0) }
    }

    /// The add button stays available even before there is a first endpoint.
    @ViewBuilder private var endpoints: some View {
        HStack(spacing: 0) {
            Text(L("网络端点")).font(.system(size: 11.5, weight: .medium)).foregroundStyle(.secondary)
                .accessibilityAddTraits(.isHeader)
            Spacer()
            Menu {
                ForEach(EndpointAddition.allCases, id: \.self) { addition in
                    if addition == .tailscaleOwnServer { Divider() }
                    Button(addition.title) { model.add(addition) }
                }
            } label: {
                Image(systemName: "plus").font(.system(size: 12.5, weight: .medium))
                    .foregroundStyle(.secondary).frame(width: 22, height: 24).contentShape(Rectangle())
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            .accessibilityLabel(TextTable.text(.message, "endpoint_add")).help(TextTable.text(.message, "endpoint_add"))
            .disabled(!model.store.status.isOpen || model.store.catalog.isEmpty)
        }
        .padding(.leading, 12).padding(.trailing, 7).padding(.top, 18)
        ForEach(model.store.endpoints) { endpoint in
            row(.endpoint(endpoint.name), EndpointKind.page(endpoint.type), endpoint.name,
                hint: endpoint.name + " · " + model.store.catalog.label(endpoint.type),
                needsUser: model.store.needsUser(endpoint))
                .contextMenu {
                    Button(L("删除端点…"), systemImage: "trash", role: .destructive) {
                        removal = EndpointRemoval(store: model.store, target: endpoint)
                    }
                }
        }
    }

    private func row(_ item: SidebarItem, _ page: Page?, _ title: String, hint: String? = nil, needsUser: Bool = false) -> some View {
        let on = item == selected
        return Button { Self.choose(item, in: model) } label: {
            HStack(spacing: 10) {
                SidebarIcon(page: page, selected: on)
                    .frame(width: 20, height: 22).accessibilityHidden(true)
                    .foregroundStyle(on ? Theme.accentText : Color.primary.opacity(dark ? 0.8 : 0.73))
                Text(title).font(.system(size: 13.5, weight: on ? .semibold : .regular))
                    .lineLimit(1).truncationMode(.middle).foregroundStyle(.primary.opacity(on ? 0.96 : 0.9))
                Spacer(minLength: 2)
                if page == .insight { InsightBadge(model: model) }
                if needsUser {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .font(.system(size: 11)).foregroundStyle(Theme.reject)
                        .accessibilityLabel(TextTable.text(.word, "state_store.attention"))
                }
            }
            .padding(.horizontal, 11).frame(height: 34).contentShape(Rectangle())
            .background {
                if on {
                    SidebarSelection().matchedGeometryEffect(id: "selection", in: selection)
                } else if hovered == item {
                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                        .fill(Color.primary.opacity(dark ? 0.055 : 0.045))
                }
            }
        }
        .buttonStyle(.plain)
        .onHover { inside in
            if inside { hovered = item } else if hovered == item { hovered = nil }
        }
        .help(hint ?? (page == .insight ? L("在独立窗口打开洞察") : title))
        .accessibilityAddTraits(on ? .isSelected : [])
        .focused($focused, equals: item)
        .onMoveCommand { move(from: item, direction: $0) }
        .id(item)
    }

    private func move(from item: SidebarItem, direction: MoveCommandDirection) {
        guard direction == .up || direction == .down else { return }
        let items = Self.order(model)
        guard let i = items.firstIndex(of: item) else { return }
        let step = direction == .down ? 1 : -1
        var next = i + step
        // Moving through the sidebar must never open a separate window.
        if items.indices.contains(next), items[next] == .page(.insight) { next += step }
        guard items.indices.contains(next) else { return }
        focused = items[next]
        Self.choose(items[next], in: model)
    }
}

/// A statistics update changes only this badge. The last snapshot can outlive the kernel.
private struct InsightBadge: View {
    let model: WindowModel

    var body: some View {
        HStack(spacing: 6) {
            if RunState.of(model.store) == .running, let count = model.stats?.usersFlows, count > 0 {
                Text(String(count)).font(.system(size: 12)).monospacedDigit()
                    .accessibilityLabel(L("%@ 条活动连接", count))
            }
            Image(systemName: "arrow.up.right").font(.system(size: 10, weight: .medium))
                .accessibilityLabel(L("在独立窗口打开"))
        }
        .foregroundStyle(.secondary)
    }
}

private struct SidebarIcon: View {
    let page: Page?
    let selected: Bool

    var body: some View {
        GlyphView(page?.glyph ?? AppObject.endpoint.glyph, drawn: drawn).symbolRenderingMode(.monochrome)
            .symbolVariant(selected ? .fill : .none).font(.system(size: 15))
    }

    /// As large as they look the same.
    private var drawn: CGFloat { page == .overview ? 18 : page == .nodes ? 19 : page == .rules ? 19.5 : 20 }
}
