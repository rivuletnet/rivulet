import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// What the "更多" tab has pushed over its list.
enum MoreStep: Hashable {
    case page(Page)
    /// A paired device, over their list.
    case device(String)
    /// One of several configurations, over their list, and its text.
    case profile(String), text
    /// Part of a configuration that is not in use, over its page, and an editor over that.
    case members(NodeScope), node, rules, rule
}

/// The "更多" tab: the pages without a tab of their own, each row with its state in a few
/// words or a number, as the Mac's sidebar badges do. The local proxy sits beside the
/// configuration; the endpoints form the 网络 group (`EndpointRows`).
struct MoreView<Content: View>: View {
    @Bindable var model: AppModel
    @ViewBuilder let page: (Page) -> Content
    @State private var proxyOpen = Screenshot.localProxy
    @State private var openedForScreenshot = false
    @State private var opened: ComponentEditing?
    @State private var deleting: String?

    var body: some View {
        NavigationStack(path: path) {
            List {
                Group {
                    Section {
                        row(.config, value: configValue, alert: false)
                        Button { proxyOpen = true } label: {
                            // Set side by side, or one under the other at the largest sizes.
                            LabeledContent {
                                if let value = proxyValue { Text(value).foregroundStyle(.secondary).monospacedDigit().lineLimit(1).minimumScaleFactor(0.7) }
                            } label: {
                                Label(phoneText("Local proxy"), systemImage: "arrow.left.arrow.right.square")
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .contentShape(Rectangle())
                        }
                        .tint(.primary)
                        .disabled(model.store.device == nil)
                        row(.devices, value: model.devices.summary(now: Date()), alert: false)
                    }
                    EndpointRows(app: model)
                    Section {
                        row(.diagnose, value: nil, alert: false)
                        row(.logs, value: nil, alert: false)
                    }
                    Section {
                        row(.settings, value: nil, alert: false)
                    }
                }
                .listRowBackground(WorkspaceRow())
            }
            .workspacePage()
            .navigationTitle(phoneText("More"))
            .navigationDestination(for: MoreStep.self) { step in
                switch step {
                case .page(let p): page(p)
                case .device(let id): DeviceView(app: model, id: id)
                case .profile(let name):
                    if let config = model.window.keptConfig { ProfilePage(app: model, model: config, name: name) }
                case .text:
                    if let config = model.window.keptConfig { ProfileTextPage(app: model, model: config) }
                case .members(let scope):
                    if let nodes = otherNodes { MemberPage(model: nodes, scope: scope) { deleting = $0 } }
                case .node:
                    if let nodes = otherNodes { NodeDetail(model: nodes, opened: opened) { deleting = $0 } }
                case .rules:
                    if let rules = otherRules { RulesContent(model: rules) }
                case .rule:
                    if let rules = otherRules { RuleEditor(model: rules) }
                }
            }
            .task(id: DevicesKey(online: model.devices.online, pairing: model.joining != nil)) { await model.devices.load() }
        }
        .modifier(NodeEditing(model: otherNodes, opened: $opened, deleting: $deleting))
        .profileRequests(model)
        .sheet(isPresented: $proxyOpen) { LocalProxySheet(store: model.store) }
        .task(id: ScreenshotKey(components: model.store.summary.components.count, catalog: !model.store.catalog.isEmpty)) { await openForScreenshot() }
        .sheet(item: Binding(get: { model.window.adding }, set: { model.window.adding = $0 })) { editor in
            EndpointFormPage(editor: editor) { name in
                model.window.added(name)
                model.refreshConfig()
                Task { await model.openSoon(endpoint: name) }
            }
        }
    }

    /// `-endpoint <name>` and `-addEndpoint <type>` for screenshots (Debug builds only), once
    /// the configuration and its schema are read.
    private func openForScreenshot() async {
        guard !openedForScreenshot else { return }
        let store = model.store
        if let name = Screenshot.endpoint, store.endpoints.contains(where: { $0.name == name }) {
            openedForScreenshot = true
            await model.openSoon(endpoint: name)
            if Screenshot.endpointForm {
                if model.window.page == .tailscale { model.window.tailscalePage.editing = true }
                if model.window.page == .wireguard { model.window.wireguardPage.editing = true }
            }
        } else if let type = Screenshot.addEndpoint, !store.catalog.isEmpty, !store.summary.components.isEmpty {
            openedForScreenshot = true
            model.window.adding = EndpointEditor(store: store, new: type)
        }
    }

    /// `端口 7488`, or `关`.
    private var proxyValue: String? {
        guard let d = model.store.device?.settings else { return nil }
        return DeviceShape.proxyPort(d).map { phoneText("Port \(String($0))") } ?? TextTable.text(.word, "switch.off")
    }

    /// The pushed page: the one shown when it has no tab, nothing at the list. It stays while
    /// another tab shows: pushed as this one comes back, it would be blank.
    private var path: Binding<[MoreStep]> {
        Binding(
            get: {
                guard !model.atMoreRoot, let page = AppModel.tabs.contains(model.tab) ? model.morePage : model.tab else { return [] }
                let device = page == .devices ? model.window.shownDevice : nil
                return [.page(page)] + (device.map { [.device($0)] } ?? []) + (page == .config ? profileSteps : [])
            },
            set: { steps in
                guard let last = steps.last else {
                    model.window.shownDevice = nil
                    model.window.finishOther()
                    return model.closePage()
                }
                switch last {
                // Back at it from what is over it; from the list it is opened as any page is.
                case .page(.config) where model.tab == .config && !model.atMoreRoot: leave(for: steps)
                case .page(let page):
                    model.window.shownDevice = nil
                    model.openListed(page)
                case .device(let id): model.window.shownDevice = id
                default: leave(for: steps)
                }
            })
    }

    private var otherNodes: NodesModel? { model.window.other == nil ? nil : model.window.nodes }
    private var otherRules: RulesModel? { model.window.other == nil ? nil : model.window.rules }

    /// What is open over the configuration page.
    private var profileSteps: [MoreStep] {
        guard let config = model.window.keptConfig else { return [] }
        var steps: [MoreStep] = []
        if let name = model.shownProfile, config.profiles.count > 1 { steps.append(.profile(name)) }
        if model.showsText { steps.append(.text) }
        if let nodes = otherNodes { steps += [.members(model.otherScope)] + (nodes.inspecting ? [.node] : []) }
        if let rules = otherRules { steps += [.rules] + (rules.inspecting ? [.rule] : []) }
        return steps
    }

    /// Closes what is not among `steps` any more, from the top.
    private func leave(for steps: [MoreStep]) {
        let gone = profileSteps.filter { !steps.contains($0) }
        if gone.contains(.node) { otherNodes?.closeInspector() }
        if gone.contains(.rule) { otherRules?.close() }
        if gone.contains(where: { if case .members = $0 { true } else { $0 == .rules } }) { model.window.finishOther() }
        if gone.contains(.text) { model.showsText = false }
        if gone.contains(where: { if case .profile = $0 { true } else { false } }) { model.shownProfile = nil }
    }

    private func row(_ p: Page, value: String?, alert: Bool) -> some View {
        NavigationLink(value: MoreStep.page(p)) {
            LabeledContent {
                if let value {
                    Text(value)
                        .foregroundStyle(alert ? Theme.danger : .secondary)
                        .monospacedDigit()
                        .lineLimit(1)
                }
            } label: {
                Label(p.title, glyph: p.glyph)
            }
        }
    }

    /// `日常 · 临时 2`: the configuration in use and its temporary modifications.
    private var configValue: String? {
        let store = model.store
        guard store.status.isOpen else { return model.configInfo?.name }
        var parts = [store.info?.profile?.name].compactMap { $0 }
        if store.overlayCount > 0 { parts.append(phoneText("Temporary: \(store.overlayCount)")) }
        return parts.joined(separator: " · ")
    }
}

/// What opening a page for a screenshot waits on.
private struct ScreenshotKey: Equatable {
    var components: Int
    var catalog: Bool
}
