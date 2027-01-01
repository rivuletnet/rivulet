import AppKit
import RivuletControl
import SwiftUI

/// What the popover's buttons do; the app supplies them.
@MainActor
public struct AppActions {
    public var openMainWindow: () -> Void
    public var openSettings: () -> Void
    public var openURL: (URL) -> Void
    /// Ends the app alone; the kernel goes on.
    public var quit: () -> Void
    /// Stops the kernel, then ends the app.
    public var stopAndQuit: () -> Void
    /// Opens the main window on a page.
    public var openPage: (Page) -> Void

    public init(
        openMainWindow: @escaping () -> Void, openSettings: @escaping () -> Void,
        openURL: @escaping (URL) -> Void, openPage: @escaping (Page) -> Void = { _ in }, quit: @escaping () -> Void,
        stopAndQuit: @escaping () -> Void = {}
    ) {
        self.openMainWindow = openMainWindow
        self.openSettings = openSettings
        self.openURL = openURL
        self.openPage = openPage
        self.quit = quit
        self.stopAndQuit = stopAndQuit
    }

    public static let none = AppActions(openMainWindow: {}, openSettings: {}, openURL: { _ in }, quit: {})
}

/// The popover measures the current rows. Its height changes for a different
/// runtime state, never for a new traffic sample or a longer selection.
public struct PopoverView: View {
    let store: KernelStore
    let actions: AppActions
    /// The browser in front when it opened.
    let recent: RecentSites?
    static var width: CGFloat {
        switch RivuletLanguage.current {
        case .zh: 348
        case .en: 392
        case .ru: 444
        }
    }

    public init(store: KernelStore, actions: AppActions, recent: RecentSites? = nil) {
        self.store = store
        self.actions = actions
        self.recent = recent
    }

    func makePopover() -> NSPopover {
        let popover = NSPopover()
        popover.behavior = .transient
        let view = onGeometryChange(for: CGSize.self, of: { $0.size }) { [weak popover] size in
            guard let popover, popover.isShown, size.height > 0, popover.contentSize != size else { return }
            popover.contentSize = size
        }
        let host = NSHostingController(rootView: view)
        host.sizingOptions = []
        popover.contentViewController = host
        popover.contentSize = host.sizeThatFits(in: CGSize(width: Self.width, height: .greatestFiniteMagnitude))
        return popover
    }

    public var body: some View {
        let state = RunState.of(store)
        let control = KernelControl.of(store, state)
        VStack(spacing: 0) {
            header(state, control)
                .padding(.horizontal, 15).padding(.top, 13).padding(.bottom, 12)
            if state == .running {
                PopoverSpeed(store: store) { actions.openPage(.insight) }
                    .padding(.horizontal, 11)
                controls
                    .padding(.horizontal, 17).padding(.vertical, 11)
                    .disabled(store.service?.busy == true || control == .updating)
                Divider().padding(.horizontal, 15)
                selectors
                    .padding(.horizontal, 7).padding(.vertical, 5)
                    .disabled(control == .updating)
                if let recent {
                    // A stack, not a group: an empty group would never read.
                    VStack(spacing: 0) {
                        if !recent.sites.isEmpty {
                            Divider().padding(.horizontal, 15)
                            sites(recent)
                                .padding(.horizontal, 7).padding(.top, 9).padding(.bottom, 5)
                                .disabled(control == .updating)
                        }
                    }
                    // Again after a change of the rules, its own included.
                    .task(id: store.info?.generation) { await recent.load() }
                }
            }
            if store.status.isOpen && store.overlayCount > 0 {
                HStack(spacing: 8) {
                    Image(systemName: "clock.arrow.circlepath").foregroundStyle(Theme.temporary)
                    Text(overlayText).lineLimit(1).truncationMode(.middle)
                    Spacer()
                    Button(L("撤销")) { store.revertOverlays() }
                        .controlSize(.small).help(L("撤销全部临时修改"))
                        .disabled(control == .updating)
                }
                .font(.callout)
                .padding(.horizontal, 10).padding(.vertical, 6)
                .background(Theme.temporary.opacity(0.095), in: RoundedRectangle(cornerRadius: 9))
                .padding(.horizontal, 9).padding(.bottom, 9)
            }
            Divider()
            footer(control)
        }
        .frame(width: Self.width)
        .fixedSize(horizontal: false, vertical: true)
    }

    private func header(_ state: RunState, _ control: KernelControl) -> some View {
        let line = statusLine(state)
        return HStack(spacing: 10) {
            RivuletAppIcon(size: 36)
            VStack(alignment: .leading, spacing: 3) {
                Text("Rivulet").font(.system(size: 15, weight: .semibold))
                HStack(spacing: 5) {
                    Dot(color: state.color)
                    Text(line).lineLimit(1).truncationMode(.middle).help(line)
                }
                .font(.system(size: 11.5)).foregroundStyle(.secondary)
            }
            Spacer(minLength: 0)
            if let face = control.face {
                Button {
                    if control == .start, store.setupGuide != nil { actions.openPage(.overview) }
                    else { control.perform(store) }
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: face.symbol).font(.system(size: 10))
                        Text(face.title).font(.system(size: 12.5, weight: .medium))
                    }
                    .fixedSize()
                    .padding(.horizontal, 13).frame(height: 28)
                    .foregroundStyle(control == .start ? Theme.onAccent : Theme.t1)
                    .background(control == .start ? Theme.accent : Theme.fill, in: Capsule())
                    .contentShape(Capsule())
                }
                .buttonStyle(.plain)
                .help(control == .stop ? L("停止，撤销对网络的改动") : face.title)
            } else if control == .connecting {
                ProgressView().controlSize(.small)
            } else {
                KernelButton(control: control, action: {}).controlSize(.small).fixedSize()
            }
        }
    }

    private func statusLine(_ state: RunState) -> String {
        if let e = store.actionError { return e }
        if let m = store.service?.note { return m }
        switch state {
        case .running:
            if let note = KernelControl.unavailableReason(store) { return "\(state.title) · \(note)" }
            return [state.title, store.info?.network.map(NetworkNames.label)].compactMap { $0 }.joined(separator: " · ")
        case .connecting: return state.title
        case .starting(let why), .failed(let why): return why
        case .stopped(let why):
            return (why ?? KernelControl.unavailableReason(store)).map { L("已停止 · %@", $0) } ?? state.title
        }
    }

    private var controls: some View {
        VStack(spacing: 8) {
            if let runtime = store.runtime {
                let modes = store.modes
                let selection = Binding(get: { runtime.mode }, set: store.setMode)
                HStack {
                    Text(L("模式")).foregroundStyle(.secondary)
                    Spacer(minLength: 10)
                    ViewThatFits(in: .horizontal) {
                        Picker(L("模式"), selection: selection) {
                            ForEach(modes, id: \.self) { Text(Labels.mode($0)).tag($0) }
                        }
                        .pickerStyle(.segmented).labelsHidden().fixedSize()
                        Menu {
                            Picker(L("模式"), selection: selection) {
                                ForEach(modes, id: \.self) { Text(Labels.mode($0)).tag($0) }
                            }.pickerStyle(.inline)
                        } label: {
                            Text(Labels.mode(runtime.mode)).lineLimit(1).truncationMode(.middle)
                        }
                        .frame(maxWidth: 220)
                    }
                }
            }
            if let look = store.captureLook {
                HStack(spacing: 7) {
                    Text(L("接管")).foregroundStyle(.secondary).fixedSize()
                    if store.captureBusy { CaptureDot(look: look, busy: true) }
                    Spacer(minLength: 4)
                    CaptureSwitch(store: store, way: .systemProxy)
                    CaptureSwitch(store: store, way: .tun)
                }
                .disabled(store.deviceBusy)
                CaptureMismatchRow(store: store)
            }
        }
    }

    private var selectors: some View {
        let groups = store.groups
        let shown = groups.prefix(groups.count > 3 ? 2 : 3)
        return VStack(spacing: 0) {
            ForEach(shown, id: \.self) { group in
                let node = store.selected(group)
                NodeRow(title: group, value: node.map(store.outboundName) ?? "—",
                        result: node.flatMap { store.role($0) == .block ? nil : store.latency($0) },
                        testing: node.map(store.isTesting) ?? false) {
                    NodeMenus.group(group, store: store)
                }
            }
            if groups.count > 3 {
                NodeRow(title: L("更多"), value: L("%@ 个选择组", groups.count - 2), result: nil, testing: false) {
                    NodeMenus.more(Array(groups.dropFirst(2)), store: store)
                }
            }
            if let ts = store.tailscale.first {
                NodeRow(title: "Tailscale", value: ts.summary, result: nil, testing: false, dot: ts.tone) {
                    NodeMenus.tailscale(store.tailscale, store: store, actions: actions)
                }
            }
            if groups.isEmpty && store.tailscale.isEmpty {
                Button { actions.openPage(.nodes) } label: {
                    Label(L("打开节点页"), object: .node)
                        .frame(maxWidth: .infinity, minHeight: 32).contentShape(Rectangle())
                }
                .buttonStyle(.plain).foregroundStyle(.secondary)
            }
        }
    }

    private func sites(_ recent: RecentSites) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 6) {
                AppIconView(app: recent.app, size: 15)
                Text(AppIdentities.shared.name(recent.app)).lineLimit(1).truncationMode(.middle)
            }
            .font(.callout).foregroundStyle(.secondary)
            .padding(.horizontal, 8).padding(.bottom, 3)
            ForEach(recent.sites) { site in
                let target = store.outboundName(site.target)
                MenuRow(help: "\(site.name) · \(target)") {
                    NodeMenus.site(site, recent: recent, store: store)
                } label: {
                    SiteIconView(domain: site.domain, name: site.title, size: 16)
                    Text(site.title).lineLimit(1).truncationMode(.middle)
                    Spacer(minLength: 4)
                    Text(target).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                        .frame(maxWidth: 130, alignment: .trailing)
                }
            }
        }
    }

    private func footer(_ control: KernelControl) -> some View {
        HStack(spacing: 14) {
            Button(action: actions.openMainWindow) {
                Label(L("打开 Rivulet"), systemImage: "macwindow")
            }
            Spacer()
            Button(action: actions.openSettings) { GlyphView(.settings) }
                .help(L("设置")).accessibilityLabel(L("设置"))
            Divider().frame(height: 13)
            if control == .stop {
                Button(TextTable.text(.message, "quit_stop"), action: actions.stopAndQuit)
            }
            Button(TextTable.text(.message, "quit"), action: actions.quit)
        }
        .buttonStyle(.plain).foregroundStyle(.secondary)
        .font(.system(size: 12))
        .padding(.horizontal, 17).frame(height: 39)
    }

    private var overlayText: String {
        let n = store.overlayCount
        if let next = store.info?.overlays?.nextExpiryMs {
            return L("临时修改 %@ · %@到期", n, Format.until(next, now: Date()))
        }
        return L("临时修改 %@", n)
    }
}

struct SpeedFigure: View {
    let label: String
    let symbol: String
    let color: Color
    let value: Double?

    var body: some View {
        let (number, unit) = value.map(Format.splitRate) ?? ("—", "")
        HStack(alignment: .firstTextBaseline, spacing: 4) {
            Image(systemName: symbol).font(.caption.weight(.semibold)).foregroundStyle(color)
            RollingText(text: number, size: 20, value: value ?? 0)
                .rollingBaseline(size: 20)
            Text(unit).font(.caption).foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityLabel("\(label) \(number) \(unit)")
    }
}

/// A row that opens a native menu beside it: the group's friendly name, the current node
/// and its latency.
struct NodeRow: View {
    let title: String
    let value: String
    let result: LatencyResult?
    let testing: Bool
    var dot: Color?
    let menu: () -> NSMenu

    var body: some View {
        MenuRow(help: "\(title) · \(value)", menu: menu) {
            Text(title).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                .frame(width: 76, alignment: .leading)
            if let dot { Circle().fill(dot).frame(width: 7, height: 7) }
            Text(value).lineLimit(1).truncationMode(.middle)
            Spacer(minLength: 4)
            if testing {
                ProgressView().controlSize(.mini)
            } else if result != nil {
                HStack(spacing: 4) {
                    Circle().fill(Theme.tone(LatencyTone(result))).frame(width: 6, height: 6)
                    Text(LatencyText.short(result)).monospacedDigit().foregroundStyle(.secondary)
                }
                .font(.callout)
            }
        }
    }
}

/// A row of the popover that opens a native menu beside it.
struct MenuRow<Label: View>: View {
    let help: String
    let menu: () -> NSMenu
    @ViewBuilder let label: () -> Label
    @State private var hovering = false
    @State private var anchor = MenuAnchor.Box()

    var body: some View {
        Button {
            anchor.popUp(menu())
        } label: {
            HStack(spacing: 8) {
                label()
                Image(systemName: "chevron.right").font(.caption2.weight(.semibold)).foregroundStyle(.tertiary)
            }
            .padding(.horizontal, 8)
            .frame(height: 32)
            .background(RoundedRectangle(cornerRadius: 6).fill(hovering ? Color.primary.opacity(0.08) : .clear))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .help(help)
        .background(MenuAnchor(box: anchor))
    }
}

/// An invisible view a native menu is popped up from, to the right of its row.
struct MenuAnchor: NSViewRepresentable {
    @MainActor
    final class Box {
        weak var view: NSView?

        func popUp(_ menu: NSMenu) {
            guard let view else { return }
            let selected = menu.items.first { $0.state == .on }
            menu.popUp(positioning: selected, at: NSPoint(x: view.bounds.maxX + 6, y: view.isFlipped ? 0 : view.bounds.maxY), in: view)
        }
    }

    let box: Box

    func makeNSView(context: Context) -> NSView {
        let v = NSView()
        box.view = v
        return v
    }

    func updateNSView(_ view: NSView, context: Context) {
        box.view = view
    }
}

/// The node rows' menus.
@MainActor
enum NodeMenus {
    /// Members with their latency right-aligned, the current one checked, then testing.
    static func group(_ group: String, store: KernelStore) -> NSMenu {
        let menu = NSMenu(title: group)
        fill(menu, group: group, store: store)
        return menu
    }

    private static func fill(_ menu: NSMenu, group: String, store: KernelStore) {
        menu.autoenablesItems = false
        let current = store.selected(group)
        menu.addItem(.sectionHeader(title: MenuText.fitting(group)))
        for m in store.members(group) {
            let item = ClosureMenuItem(store.outboundName(m)) { store.select(group, m) }
            item.attributedTitle = titled(store.outboundName(m), latency: store.measured(m), testing: store.isTesting(m))
            item.toolTip = m
            item.state = m == current ? .on : .off
            menu.addItem(item)
        }
        menu.addItem(.separator())
        menu.addItem(ClosureMenuItem(TextTable.text(.word, "group_switch_reason.probe")) { store.test([group]) })
    }

    /// Where a site can go, the way it goes now checked.
    static func site(_ site: RecentSites.Site, recent: RecentSites, store: KernelStore) -> NSMenu {
        let menu = NSMenu(title: site.title)
        menu.addItem(.sectionHeader(title: MenuText.fitting(site.title)))
        for target in store.rerouteTargets {
            let item = ClosureMenuItem(store.outboundName(target)) {
                Task { await recent.send(site, to: target) }
            }
            item.state = target == site.target ? .on : .off
            menu.addItem(item)
        }
        return menu
    }

    /// AppKit holds the parent item while tracking the menu. Its submenu
    /// requests the member list only when the pointer or keyboard opens it.
    private final class GroupItem: NSMenuItem, NSMenuDelegate {
        let group: String
        let store: KernelStore

        @MainActor init(_ group: String, store: KernelStore) {
            self.group = group
            self.store = store
            let member = store.selected(group)
            super.init(title: group, action: nil, keyEquivalent: "")
            attributedTitle = NodeMenus.titled(
                group, latency: member.flatMap(store.latency), testing: member.map(store.isTesting) ?? false, detail: member.map(store.outboundName))
            toolTip = [group, member.map(store.outboundName)].compactMap { $0 }.joined(separator: " · ")
            let choices = NSMenu(title: group)
            choices.delegate = self
            submenu = choices
        }

        required init(coder: NSCoder) { fatalError("not used") }

        func menuNeedsUpdate(_ menu: NSMenu) {
            guard menu.numberOfItems == 0 else { return }
            NodeMenus.fill(menu, group: group, store: store)
        }
    }

    static func submenu(_ group: String, store: KernelStore) -> NSMenuItem {
        GroupItem(group, store: store)
    }

    static func more(_ groups: [String], store: KernelStore) -> NSMenu {
        let menu = NSMenu()
        for group in groups { menu.addItem(submenu(group, store: store)) }
        return menu
    }

    static func tailscale(_ endpoints: [TailscaleStatus], store: KernelStore, actions: AppActions) -> NSMenu {
        let menu = NSMenu()
        menu.autoenablesItems = false
        for ts in endpoints {
            func info(_ text: String) {
                let item = NSMenuItem(title: text, action: nil, keyEquivalent: "")
                item.isEnabled = false
                menu.addItem(item)
            }
            info(endpoints.count > 1 ? L("%@：%@", ts.name, Labels.tailscaleState(ts.state)) : Labels.tailscaleState(ts.state))
            if ts.state == .running {
                info(L("在线 %@ 台 · 直连 %@ 台 · 共 %@ 台", ts.onlinePeers, ts.directPeers, ts.peers.count))
            }
            if let node = ts.node { info("\(node.name) · \(node.addresses.first ?? "")") }
            if let exit = ts.exitNode, let text = ExitNodeText.summary(ts) { info(L("出口节点：%@%@", text, exit.usable ? "" : L("（不可用）"))) }
            if ts.state == .needsLogin {
                if let s = ts.loginUrl, let url = URL(string: s) {
                    menu.addItem(ClosureMenuItem(L("在浏览器中登录…")) { actions.openURL(url) })
                } else {
                    menu.addItem(ClosureMenuItem(L("登录…")) { store.tailscaleLogin(ts.name) })
                }
            }
            menu.addItem(.separator())
        }
        menu.addItem(ClosureMenuItem(L("打开 Tailscale 页面")) { actions.openPage(.tailscale) })
        return menu
    }

    /// `name                86 ms`, the latency right-aligned and grey.
    static func titled(_ name: String, latency: LatencyResult?, testing: Bool, detail: String? = nil) -> NSAttributedString {
        let font = NSFont.menuFont(ofSize: 0)
        let numeric = NSFont.monospacedDigitSystemFont(ofSize: font.pointSize, weight: .regular)
        let style = NSMutableParagraphStyle()
        let width = font.pointSize * 24
        style.tabStops = [NSTextTab(textAlignment: .right, location: width)]
        let status = testing ? L("测量中") : (latency == nil ? "" : LatencyText.short(latency))
        let right = MenuText.fitting(status, width: width * 0.36, font: numeric)
        let reserved = right.isEmpty ? 0 : (right as NSString).size(withAttributes: [.font: numeric]).width + 28
        let room = width - reserved
        let title = MenuText.fitting(name, width: detail == nil ? room : room * 0.52, font: font)
        let s = NSMutableAttributedString(string: title, attributes: [.paragraphStyle: style, .font: font])
        if let detail {
            let rest = MenuText.fitting(detail, width: room - s.size().width - 10, font: font)
            s.append(NSAttributedString(string: "  \(rest)", attributes: [
                .foregroundColor: NSColor.secondaryLabelColor, .font: font, .paragraphStyle: style,
            ]))
        }
        if !right.isEmpty {
            let dot = NSColor(Theme.tone(LatencyTone(latency)))
            s.append(NSAttributedString(string: "\t● ", attributes: [.foregroundColor: testing ? NSColor.tertiaryLabelColor : dot, .font: NSFont.systemFont(ofSize: 9), .paragraphStyle: style]))
            s.append(NSAttributedString(string: right, attributes: [
                .foregroundColor: NSColor.secondaryLabelColor, .paragraphStyle: style,
                .font: numeric,
            ]))
        }
        return s
    }
}
